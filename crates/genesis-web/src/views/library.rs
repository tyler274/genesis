//! Library Browser with Calibre search DSL, collapsible 9-category Tag Browser sidebar,
//! Saved Searches bar, Catalog Export (CSV/BibTeX/XML/EPUB), Check Library modal,
//! Global Highlights & Notes modal, Random Book picker, EPUB Book Editor modal,
//! Book Detail Drawer, and accessible AI Research & Cover Studio drawer.

use std::collections::{BTreeMap, BTreeSet};

use gloo_net::http::Request;
use leptos::html::Input;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::components::A;
use leptos_router::hooks::use_navigate;
use serde::{Deserialize, Serialize};
use serde::de::DeserializeOwned;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen::closure::Closure;
use web_sys::{FileReader, HtmlInputElement, KeyboardEvent, RequestCredentials};

use crate::api::ApiClient;
use crate::api_types::{
    ApplyResearchRequestDto, BookRecordDto, CategoryNoteDto, CoverApplyRequestDto,
    CoverArtBrief, CoverCandidateDto, CoverGenBackendChoice, CoverGenerateRequestDto,
    CoverStylePreset, EpubEditorEntryDto, EpubEditorSaveRequestDto, ErrorResponse,
    GlobalAnnotationItemDto, LibraryEntryDto, LibraryHealthReportDto, MihonCategoryDto,
    ResearchApplySelection, ResearchBookRequestDto, ResearchBookResponseDto, SavedSearchDto,
    SwitchLibraryRequestDto, TagBrowserCategoryDto, base64_encode_bytes, book_has_metadata_gap,
    format_book_cover_alt,
};
use crate::components::a11y::use_focus_trap;
use crate::components::mihon_panels::{filter_books_by_category_ids, sort_categories_for_display};
use crate::components::shell_model::ReadingProgressRecord;
use crate::components::{
    BookMihonControls, CategoryManagerModal, CategoryTabsBar, EmptyState, ErrorBanner, HelpTip,
    LiveAnnouncer, SeriesHubDrawer, StarRating, TrackerPanel,
};
use crate::format::{format_bytes, is_network_error, parse_tag_list, toggle_search_token};
use crate::state::{AppState, ToastKind};
use crate::tauri_bridge;
use crate::views::settings::{
    CalibrePreferencesBundleDto, ColorRuleOperatorDto, ColumnColorRuleDto, VisibleColumnConfigDto,
    fetch_preferences,
};

const QUICK_CHIPS: &[(&str, &str)] = &[
    ("★ 4+", "rating:>=8"),
    ("English", "languages:eng"),
    ("Has Series", "series:true"),
    ("EPUB", "format:EPUB"),
    ("Audio", "format:M4B"),
];

const KEY_COVER_SIZE_PX: &str = "genesis_cover_size_px";
const KEY_VIRTUAL_SHELVES: &str = "genesis_virtual_shelves";
const KEY_LIBRARY_INSPECTOR_DOCKED: &str = "genesis_library_inspector_docked";
const COVER_SIZE_MIN_PX: u16 = 140;
const COVER_SIZE_MAX_PX: u16 = 260;
const COVER_SIZE_DEFAULT_PX: u16 = 195;
const COVER_SIZE_PRESETS: &[(&str, u16)] = &[("S", 150), ("M", 195), ("L", 240)];

/// Six classic cloth-bound placeholder cover CSS classes used for un-covered books.
pub const CLOTH_PALETTES: &[&str] = &[
    "cloth-burgundy",
    "cloth-forest",
    "cloth-slate",
    "cloth-ochre",
    "cloth-plum",
    "cloth-midnight",
];

/// Deterministically hashes `(title, author)` across [`CLOTH_PALETTES`] using FNV-1a.
pub fn book_cloth_palette(title: &str, author: &str) -> &'static str {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in title
        .trim()
        .to_ascii_lowercase()
        .bytes()
        .chain(std::iter::once(b'\x1f'))
        .chain(author.trim().to_ascii_lowercase().bytes())
    {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    CLOTH_PALETTES[(hash as usize) % CLOTH_PALETTES.len()]
}

/// Built-in and user-pinned virtual shelves shown in the Library `.virtual-shelves-bar`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum VirtualShelfKind {
    AllBooks,
    CurrentlyReading,
    Favorites,
    ToNarrate,
    Finished,
    Custom(String),
}

impl VirtualShelfKind {
    pub const BUILTINS: &'static [VirtualShelfKind] = &[
        VirtualShelfKind::AllBooks,
        VirtualShelfKind::CurrentlyReading,
        VirtualShelfKind::Favorites,
        VirtualShelfKind::ToNarrate,
        VirtualShelfKind::Finished,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            VirtualShelfKind::AllBooks => "All Books",
            VirtualShelfKind::CurrentlyReading => "Currently Reading",
            VirtualShelfKind::Favorites => "Favorites",
            VirtualShelfKind::ToNarrate => "To Narrate",
            VirtualShelfKind::Finished => "Finished",
            VirtualShelfKind::Custom(_) => "Custom",
        }
    }
}

/// User-pinned virtual shelf backed by a Calibre search query persisted in `localStorage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomVirtualShelf {
    pub id: String,
    pub label: String,
    pub query: String,
}

/// Returns `true` when `book` matches the active virtual shelf filter.
///
/// `VirtualShelfKind::Custom(_)` shelves filter server-side via their stored search query,
/// so client-side matching passes them through.
pub fn matches_virtual_shelf(
    shelf: &VirtualShelfKind,
    book: &BookRecordDto,
    progress: &BTreeMap<i64, ReadingProgressRecord>,
) -> bool {
    match shelf {
        VirtualShelfKind::AllBooks | VirtualShelfKind::Custom(_) => true,
        VirtualShelfKind::CurrentlyReading => progress
            .get(&book.id)
            .is_some_and(|r| r.percent > 0.0 && !r.finished),
        VirtualShelfKind::Favorites => book.rating.is_some_and(|r| r >= 8),
        VirtualShelfKind::ToNarrate => {
            let has_audio = book.audio_format().is_some();
            let has_narration_tag = book.tags.iter().any(|t| {
                let lt = t.trim().to_ascii_lowercase();
                lt == "narrated" || lt == "audiobook"
            });
            !has_audio && !has_narration_tag
        }
        VirtualShelfKind::Finished => progress.get(&book.id).is_some_and(|r| r.finished),
    }
}

fn format_today_reading_mins(today_seconds: u64) -> String {
    let mins = today_seconds / 60;
    if mins == 0 && today_seconds > 0 {
        "<1m".to_string()
    } else {
        format!("{mins}m")
    }
}

fn load_custom_shelves() -> Vec<CustomVirtualShelf> {
    crate::state::load_storage(KEY_VIRTUAL_SHELVES)
        .and_then(|raw| serde_json::from_str::<Vec<CustomVirtualShelf>>(&raw).ok())
        .unwrap_or_default()
}

fn save_custom_shelves(shelves: &[CustomVirtualShelf]) {
    if let Ok(json) = serde_json::to_string(shelves) {
        crate::state::save_storage(KEY_VIRTUAL_SHELVES, &json);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortColumn {
    Title,
    Author,
    Series,
    Rating,
    Format,
    Modified,
}

impl SortColumn {
    fn default_dir(self) -> SortDir {
        match self {
            SortColumn::Rating | SortColumn::Modified => SortDir::Desc,
            _ => SortDir::Asc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortDir {
    Asc,
    Desc,
}

impl SortDir {
    fn flip(self) -> Self {
        match self {
            SortDir::Asc => SortDir::Desc,
            SortDir::Desc => SortDir::Asc,
        }
    }

    fn aria_sort(self) -> &'static str {
        match self {
            SortDir::Asc => "ascending",
            SortDir::Desc => "descending",
        }
    }

    fn arrow(self) -> &'static str {
        match self {
            SortDir::Asc => "▲",
            SortDir::Desc => "▼",
        }
    }
}

#[derive(Debug, Clone)]
struct ContextMenuState {
    book: BookRecordDto,
    x: f64,
    y: f64,
}

fn clamp_cover_size_px(raw: i32) -> u16 {
    raw.clamp(COVER_SIZE_MIN_PX as i32, COVER_SIZE_MAX_PX as i32) as u16
}

fn compare_books(
    a: &BookRecordDto,
    b: &BookRecordDto,
    col: SortColumn,
    dir: SortDir,
) -> std::cmp::Ordering {
    if col == SortColumn::Series {
        let sa = a.series.as_deref().unwrap_or("").trim().to_ascii_lowercase();
        let sb = b.series.as_deref().unwrap_or("").trim().to_ascii_lowercase();
        return match (sa.is_empty(), sb.is_empty()) {
            (true, true) => a.id.cmp(&b.id),
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            (false, false) => {
                let ord = sa
                    .cmp(&sb)
                    .then_with(|| {
                        a.series_index
                            .partial_cmp(&b.series_index)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .then_with(|| a.id.cmp(&b.id));
                match dir {
                    SortDir::Asc => ord,
                    SortDir::Desc => ord.reverse(),
                }
            }
        };
    }

    let ord = match col {
        SortColumn::Title => {
            let ka = a
                .sort
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&a.title)
                .to_ascii_lowercase();
            let kb = b
                .sort
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&b.title)
                .to_ascii_lowercase();
            ka.cmp(&kb)
        }
        SortColumn::Author => {
            let ka = a
                .author_sort
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| a.primary_author())
                .to_ascii_lowercase();
            let kb = b
                .author_sort
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| b.primary_author())
                .to_ascii_lowercase();
            ka.cmp(&kb)
        }
        SortColumn::Series => std::cmp::Ordering::Equal,
        SortColumn::Rating => a.rating.unwrap_or(0).cmp(&b.rating.unwrap_or(0)),
        SortColumn::Format => {
            let fa = a
                .formats
                .first()
                .map(|f| f.format.to_ascii_uppercase())
                .unwrap_or_default();
            let fb = b
                .formats
                .first()
                .map(|f| f.format.to_ascii_uppercase())
                .unwrap_or_default();
            fa.cmp(&fb)
        }
        SortColumn::Modified => {
            let ma = if !a.last_modified.trim().is_empty() {
                a.last_modified.as_str()
            } else {
                a.timestamp.as_deref().unwrap_or("")
            };
            let mb = if !b.last_modified.trim().is_empty() {
                b.last_modified.as_str()
            } else {
                b.timestamp.as_deref().unwrap_or("")
            };
            ma.cmp(mb)
        }
    };
    let ord = ord.then_with(|| a.id.cmp(&b.id));
    match dir {
        SortDir::Asc => ord,
        SortDir::Desc => ord.reverse(),
    }
}

fn compute_shift_range_ids(
    ordered_ids: &[i64],
    anchor_id: Option<i64>,
    target_id: i64,
) -> Vec<i64> {
    let Some(anchor) = anchor_id else {
        return vec![target_id];
    };
    let Some(a_idx) = ordered_ids.iter().position(|&id| id == anchor) else {
        return vec![target_id];
    };
    let Some(t_idx) = ordered_ids.iter().position(|&id| id == target_id) else {
        return vec![target_id];
    };
    let (lo, hi) = if a_idx <= t_idx {
        (a_idx, t_idx)
    } else {
        (t_idx, a_idx)
    };
    ordered_ids[lo..=hi].to_vec()
}

fn step_grid_index(current: Option<usize>, len: usize, cols: usize, key: &str) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let cols = cols.max(1);
    let cur = match current {
        Some(i) => i.min(len - 1),
        None => return Some(0),
    };
    let next = match key {
        "ArrowRight" => (cur + 1).min(len - 1),
        "ArrowLeft" => cur.saturating_sub(1),
        "ArrowDown" => (cur + cols).min(len - 1),
        "ArrowUp" => cur.saturating_sub(cols),
        "Home" => 0,
        "End" => len - 1,
        _ => return current,
    };
    Some(next)
}

fn clamp_menu_position(
    x: f64,
    y: f64,
    menu_w: f64,
    menu_h: f64,
    vp_w: f64,
    vp_h: f64,
) -> (f64, f64) {
    let pad = 8.0;
    let max_x = (vp_w - menu_w - pad).max(pad);
    let max_y = (vp_h - menu_h - pad).max(pad);
    (x.clamp(pad, max_x), y.clamp(pad, max_y))
}

fn sanitize_download_filename(title: &str, ext: &str) -> String {
    let stem: String = title
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect::<String>()
        .trim()
        .chars()
        .take(80)
        .collect();
    let stem = if stem.is_empty() {
        "book".to_string()
    } else {
        stem
    };
    let clean_ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if clean_ext.is_empty() {
        stem
    } else {
        format!("{stem}.{clean_ext}")
    }
}

fn format_short_date(book: &BookRecordDto) -> String {
    let raw = if !book.last_modified.trim().is_empty() {
        book.last_modified.trim()
    } else if let Some(ts) = book.timestamp.as_deref() {
        ts.trim()
    } else {
        ""
    };
    if !raw.is_empty() {
        raw.chars().take(10).collect()
    } else {
        "—".to_string()
    }
}

fn event_client_xy(ev: &JsValue) -> (f64, f64) {
    let x = js_sys::Reflect::get(ev, &JsValue::from_str("clientX"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(16.0);
    let y = js_sys::Reflect::get(ev, &JsValue::from_str("clientY"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(16.0);
    (x, y)
}

fn event_shift_key(ev: &JsValue) -> bool {
    js_sys::Reflect::get(ev, &JsValue::from_str("shiftKey"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn event_ctrl_or_meta(ev: &JsValue) -> bool {
    let ctrl = js_sys::Reflect::get(ev, &JsValue::from_str("ctrlKey"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let meta = js_sys::Reflect::get(ev, &JsValue::from_str("metaKey"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    ctrl || meta
}

fn viewport_size() -> (f64, f64) {
    let Some(win) = web_sys::window() else {
        return (1280.0, 720.0);
    };
    let w = js_sys::Reflect::get(win.as_ref(), &JsValue::from_str("innerWidth"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(1280.0);
    let h = js_sys::Reflect::get(win.as_ref(), &JsValue::from_str("innerHeight"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(720.0);
    (w, h)
}

fn measure_grid_columns() -> usize {
    let Some(win) = web_sys::window() else {
        return 1;
    };
    let Some(doc) = win.document() else {
        return 1;
    };
    let Ok(Some(grid)) = doc.query_selector(".book-grid") else {
        return 1;
    };
    let Ok(get_style_val) = js_sys::Reflect::get(win.as_ref(), &JsValue::from_str("getComputedStyle"))
    else {
        return 1;
    };
    let Ok(get_style_fn) = get_style_val.dyn_into::<js_sys::Function>() else {
        return 1;
    };
    let Ok(style) = get_style_fn.call1(win.as_ref(), grid.as_ref()) else {
        return 1;
    };
    let cols_str = js_sys::Reflect::get(&style, &JsValue::from_str("gridTemplateColumns"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    let count = cols_str
        .split_whitespace()
        .filter(|tok| !tok.is_empty() && *tok != "none")
        .count();
    count.max(1)
}

fn scroll_book_into_view(idx: usize) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let sel = format!("[data-book-idx=\"{idx}\"]");
    let Ok(Some(el)) = doc.query_selector(&sel) else {
        return;
    };
    if let Ok(fn_val) = js_sys::Reflect::get(el.as_ref(), &JsValue::from_str("scrollIntoView"))
        && let Ok(func) = fn_val.dyn_into::<js_sys::Function>()
    {
        let opts = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("block"), &JsValue::from_str("nearest"));
        let _ = func.call1(el.as_ref(), &opts);
    }
}

fn focus_first_context_menu_item() {
    spawn_local(async move {
        gloo_timers::future::TimeoutFuture::new(0).await;
        let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let Some(menu) = doc.get_element_by_id("book-context-menu") else {
            return;
        };
        if let Ok(Some(btn)) = menu.query_selector("[role='menuitem']:not([disabled])")
            && let Ok(fn_val) = js_sys::Reflect::get(btn.as_ref(), &JsValue::from_str("focus"))
            && let Ok(focus_fn) = fn_val.dyn_into::<js_sys::Function>()
        {
            let _ = focus_fn.call0(btn.as_ref());
        }
    });
}

fn step_context_menu_focus(down: bool) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let Some(menu) = doc.get_element_by_id("book-context-menu") else {
        return;
    };
    let Ok(qsa_val) = js_sys::Reflect::get(menu.as_ref(), &JsValue::from_str("querySelectorAll"))
    else {
        return;
    };
    let Ok(qsa_fn) = qsa_val.dyn_into::<js_sys::Function>() else {
        return;
    };
    let Ok(list) = qsa_fn.call1(
        menu.as_ref(),
        &JsValue::from_str("[role='menuitem']:not([disabled])"),
    ) else {
        return;
    };
    let len = js_sys::Reflect::get(&list, &JsValue::from_str("length"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as u32;
    if len == 0 {
        return;
    }
    let active = js_sys::Reflect::get(doc.as_ref(), &JsValue::from_str("activeElement"))
        .ok()
        .and_then(|v| v.dyn_into::<web_sys::Element>().ok());
    let mut cur_idx: Option<u32> = None;
    for i in 0..len {
        if let Ok(item) = js_sys::Reflect::get_u32(&list, i)
            && let Ok(el) = item.dyn_into::<web_sys::Element>()
            && active.as_ref().is_some_and(|a| el.is_same_node(Some(a)))
        {
            cur_idx = Some(i);
            break;
        }
    }
    let next = match cur_idx {
        Some(i) if down => (i + 1) % len,
        Some(i) => {
            if i == 0 {
                len - 1
            } else {
                i - 1
            }
        }
        None if down => 0,
        None => len - 1,
    };
    if let Ok(item) = js_sys::Reflect::get_u32(&list, next)
        && let Ok(fn_val) = js_sys::Reflect::get(&item, &JsValue::from_str("focus"))
        && let Ok(focus_fn) = fn_val.dyn_into::<js_sys::Function>()
    {
        let _ = focus_fn.call0(&item);
    }
}

async fn fetch_and_save_native(
    client: ApiClient,
    url: String,
    filename: String,
) -> Result<Option<String>, String> {
    let resp = crud_auth(&client, Request::get(&url))
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    let status = resp.status();
    if !(200..300).contains(&status) {
        return Err(format!("Download failed (HTTP {status})"));
    }
    let bytes = resp
        .binary()
        .await
        .map_err(|e| format!("Failed reading download bytes: {e}"))?;
    let base64_bytes = base64_encode_bytes(&bytes);
    let args = serde_json::json!({
        "filename": filename,
        "base64Bytes": base64_bytes,
    });
    tauri_bridge::invoke::<_, Option<String>>(tauri_bridge::CMD_SAVE_BYTES_WITH_DIALOG, &args).await
}

// ---------------------------------------------------------------------------
// Self-contained M23 CRUD / Trash / Bulk Edit / Convert / Polish DTOs & HTTP
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct CustomColumnValueDto {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq)]
struct CustomColumnEditRow {
    id: u64,
    label: String,
    kind: String,
    value_text: String,
}

#[derive(Debug, Default, Serialize)]
struct CreateBookRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    series: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    series_index: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publisher: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comments: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rating: Option<i64>,
    #[serde(default)]
    languages: Vec<String>,
    #[serde(default)]
    identifiers: BTreeMap<String, String>,
    #[serde(default)]
    custom_columns: BTreeMap<String, CustomColumnValueDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_base64: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cover_base64: Option<String>,
}

#[derive(Debug, Default, Serialize)]
struct UpdateBookRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    authors: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    series: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    series_index: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publisher: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comments: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rating: Option<Option<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    languages: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    identifiers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    custom_columns: BTreeMap<String, CustomColumnValueDto>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct TrashedBookDto {
    id: i64,
    title: String,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    series: Option<String>,
    #[serde(default)]
    series_index: f64,
    #[serde(default)]
    formats: Vec<String>,
    #[serde(default)]
    deleted_at: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct TrashListResponseDto {
    books: Vec<TrashedBookDto>,
    #[serde(default)]
    #[allow(dead_code)]
    total: usize,
}

#[derive(Debug, Default, Serialize)]
struct BulkEditRequestDto {
    book_ids: Vec<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    authors: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replace_tags: Option<Vec<String>>,
    #[serde(default)]
    add_tags: Vec<String>,
    #[serde(default)]
    remove_tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    series: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    series_index: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publisher: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comments: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rating: Option<Option<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    languages: Option<Vec<String>>,
    #[serde(default)]
    add_identifiers: BTreeMap<String, String>,
    #[serde(default)]
    remove_identifiers: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct BulkEditResponseDto {
    updated: usize,
    books: Vec<BookRecordDto>,
}

#[derive(Debug, Default, Serialize)]
struct ConvertOptionsDto {
    smarten_punctuation: bool,
    heuristic_cleanup: bool,
    css_transform_rules: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chapter_regex: Option<String>,
    generate_toc: bool,
}

#[derive(Debug, Serialize)]
struct ConvertBookRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    source_format: Option<String>,
    target_format: String,
    options: ConvertOptionsDto,
    replace: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct ConvertBookResponseDto {
    book_id: i64,
    source_format: String,
    target_format: String,
    size_bytes: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
struct PolishOptionsDto {
    smarten_punctuation: bool,
    remove_unused_css: bool,
    remove_unused_images: bool,
    insert_jacket: bool,
    remove_jacket: bool,
    add_soft_hyphens: bool,
    remove_soft_hyphens: bool,
    upgrade_epub3: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PolishReportDto {
    metadata_updated: bool,
    cover_embedded: bool,
    smartened_files: usize,
    removed_css_rules: usize,
    #[serde(default)]
    removed_images: Vec<String>,
    jacket_inserted: bool,
    jacket_removed: bool,
    soft_hyphens_added: usize,
    soft_hyphens_removed: usize,
    upgraded_epub3: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct PolishBookResponseDto {
    book_id: i64,
    size_bytes: usize,
    report: PolishReportDto,
}

fn crud_credentials(client: &ApiClient) -> RequestCredentials {
    if client.base_url.is_empty() {
        RequestCredentials::SameOrigin
    } else {
        RequestCredentials::Include
    }
}

fn crud_auth(
    client: &ApiClient,
    req: gloo_net::http::RequestBuilder,
) -> gloo_net::http::RequestBuilder {
    let req = req.credentials(crud_credentials(client));
    if let Some(token) = &client.token {
        req.header("Authorization", &format!("Bearer {token}"))
    } else {
        req
    }
}

async fn crud_parse<T: DeserializeOwned>(resp: gloo_net::http::Response) -> Result<T, String> {
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("Failed reading response body: {e}"))?;
    if (200..300).contains(&status) {
        serde_json::from_str::<T>(&text)
            .map_err(|e| format!("Invalid JSON response ({status}): {e}"))
    } else if let Ok(err) = serde_json::from_str::<ErrorResponse>(&text) {
        Err(format!("HTTP {status}: {}", err.error))
    } else if text.trim().is_empty() {
        Err(format!("HTTP {status}"))
    } else {
        Err(format!("HTTP {status}: {text}"))
    }
}

async fn crud_get<T: DeserializeOwned>(client: &ApiClient, path: &str) -> Result<T, String> {
    let resp = crud_auth(client, Request::get(&client.url(path)))
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    crud_parse(resp).await
}

async fn crud_post<B: Serialize, T: DeserializeOwned>(
    client: &ApiClient,
    path: &str,
    body: &B,
) -> Result<T, String> {
    let req = crud_auth(client, Request::post(&client.url(path)))
        .json(body)
        .map_err(|e| format!("Request serialization failed: {e}"))?;
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    crud_parse(resp).await
}

async fn crud_post_empty<T: DeserializeOwned>(client: &ApiClient, path: &str) -> Result<T, String> {
    let resp = crud_auth(client, Request::post(&client.url(path)))
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    crud_parse(resp).await
}

async fn crud_put<B: Serialize, T: DeserializeOwned>(
    client: &ApiClient,
    path: &str,
    body: &B,
) -> Result<T, String> {
    let req = crud_auth(client, Request::put(&client.url(path)))
        .json(body)
        .map_err(|e| format!("Request serialization failed: {e}"))?;
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    crud_parse(resp).await
}

async fn crud_delete<T: DeserializeOwned>(client: &ApiClient, path: &str) -> Result<T, String> {
    let resp = crud_auth(client, Request::delete(&client.url(path)))
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    crud_parse(resp).await
}

fn parse_csv_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let t = part.trim();
        if !t.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(t)) {
            out.push(t.to_string());
        }
    }
    out
}

fn parse_kv_lines(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if !key.is_empty() {
                map.insert(key.to_string(), val.to_string());
            }
        }
    }
    map
}

fn format_kv_lines(map: &BTreeMap<String, String>) -> String {
    map.iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn custom_rows_from_book(book: &BookRecordDto, next_id: &mut u64) -> Vec<CustomColumnEditRow> {
    book.custom_columns
        .iter()
        .map(|(label, val)| {
            let id = *next_id;
            *next_id += 1;
            let (kind, value_text) = if let Some(obj) = val.as_object()
                && let Some(t) = obj.get("type").and_then(|v| v.as_str())
            {
                let v = obj.get("value");
                let text = match (t, v) {
                    ("null", _) | (_, None) | (_, Some(serde_json::Value::Null)) => String::new(),
                    ("multiple", Some(serde_json::Value::Array(arr))) => arr
                        .iter()
                        .filter_map(|x| x.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    ("series", Some(serde_json::Value::Object(so))) => {
                        let name = so.get("name").and_then(|x| x.as_str()).unwrap_or("");
                        let idx = so.get("index").and_then(|x| x.as_f64()).unwrap_or(1.0);
                        format!("{name}#{idx}")
                    }
                    (_, Some(serde_json::Value::String(s))) => s.clone(),
                    (_, Some(other)) => other.to_string(),
                };
                (t.to_string(), text)
            } else if let Some(s) = val.as_str() {
                ("text".to_string(), s.to_string())
            } else if let Some(b) = val.as_bool() {
                ("bool".to_string(), b.to_string())
            } else if let Some(i) = val.as_i64() {
                ("int".to_string(), i.to_string())
            } else if let Some(f) = val.as_f64() {
                ("float".to_string(), f.to_string())
            } else if let Some(arr) = val.as_array() {
                (
                    "multiple".to_string(),
                    arr.iter()
                        .map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string()))
                        .collect::<Vec<_>>()
                        .join(", "),
                )
            } else if val.is_null() {
                ("null".to_string(), String::new())
            } else {
                ("text".to_string(), val.to_string())
            };
            CustomColumnEditRow {
                id,
                label: label.clone(),
                kind,
                value_text,
            }
        })
        .collect()
}

fn build_custom_columns_map(
    rows: &[CustomColumnEditRow],
) -> Result<BTreeMap<String, CustomColumnValueDto>, String> {
    let mut map = BTreeMap::new();
    for row in rows {
        let label = row.label.trim().trim_start_matches('#');
        if label.is_empty() {
            continue;
        }
        let raw = row.value_text.trim();
        let dto = match row.kind.as_str() {
            "null" => CustomColumnValueDto {
                kind: "null".to_string(),
                value: None,
            },
            "multiple" => CustomColumnValueDto {
                kind: "multiple".to_string(),
                value: Some(serde_json::json!(parse_csv_list(raw))),
            },
            "int" => {
                let parsed = raw
                    .parse::<i64>()
                    .map_err(|_| format!("Custom column '#{label}': expected integer, got '{raw}'"))?;
                CustomColumnValueDto {
                    kind: "int".to_string(),
                    value: Some(serde_json::json!(parsed)),
                }
            }
            "float" => {
                let parsed = raw
                    .parse::<f64>()
                    .map_err(|_| format!("Custom column '#{label}': expected number, got '{raw}'"))?;
                CustomColumnValueDto {
                    kind: "float".to_string(),
                    value: Some(serde_json::json!(parsed)),
                }
            }
            "rating" => {
                let parsed = raw.parse::<i64>().map_err(|_| {
                    format!("Custom column '#{label}': expected rating 0-10, got '{raw}'")
                })?;
                CustomColumnValueDto {
                    kind: "rating".to_string(),
                    value: Some(serde_json::json!(parsed.clamp(0, 10))),
                }
            }
            "bool" => {
                let b = matches!(raw.to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "y" | "on");
                CustomColumnValueDto {
                    kind: "bool".to_string(),
                    value: Some(serde_json::json!(b)),
                }
            }
            "date_time" => CustomColumnValueDto {
                kind: "date_time".to_string(),
                value: Some(serde_json::json!(raw)),
            },
            "series" => {
                let (name, idx) = if let Some((n, i)) = raw.rsplit_once('#') {
                    (n.trim(), i.trim().parse::<f64>().unwrap_or(1.0))
                } else {
                    (raw, 1.0)
                };
                CustomColumnValueDto {
                    kind: "series".to_string(),
                    value: Some(serde_json::json!({ "name": name, "index": idx })),
                }
            }
            _ => CustomColumnValueDto {
                kind: "text".to_string(),
                value: Some(serde_json::json!(raw)),
            },
        };
        map.insert(label.to_string(), dto);
    }
    Ok(map)
}

fn infer_format_from_filename(name: &str) -> Option<String> {
    let (_, ext) = name.rsplit_once('.')?;
    let clean = ext.trim().to_ascii_uppercase();
    if clean.is_empty() { None } else { Some(clean) }
}

fn read_input_file_as_data_url(
    input: HtmlInputElement,
    on_loaded: impl FnOnce(String, String) + 'static,
) {
    let Some(files) = input.files() else {
        return;
    };
    let Some(file) = files.get(0) else {
        return;
    };
    let filename = file.name();
    let Ok(reader) = FileReader::new() else {
        return;
    };
    let reader_clone = reader.clone();
    let cb = Closure::once_into_js(move |_ev: web_sys::ProgressEvent| {
        if let Ok(val) = reader_clone.result()
            && let Some(data_url) = val.as_string()
        {
            on_loaded(filename, data_url);
        }
    });
    reader.set_onload(Some(cb.as_ref().unchecked_ref()));
    let _ = reader.read_as_data_url(&file);
}

#[derive(Debug, Clone)]
struct PaletteEntry {
    id: &'static str,
    title: &'static str,
    hint: &'static str,
    keywords: &'static str,
}

const PALETTE_ENTRIES: &[PaletteEntry] = &[
    PaletteEntry {
        id: "add-book",
        title: "Add / Upload Book",
        hint: "Create book with metadata, format file & cover",
        keywords: "upload create new import epub txt add",
    },
    PaletteEntry {
        id: "edit-metadata",
        title: "Edit Selected Book Metadata",
        hint: "Open full metadata & custom columns editor",
        keywords: "update modify custom columns tags authors series",
    },
    PaletteEntry {
        id: "bulk-edit",
        title: "Bulk Edit Selected Books",
        hint: "Patch tags, series, publisher, rating across selection",
        keywords: "batch mass edit multiple",
    },
    PaletteEntry {
        id: "trash",
        title: "Open Trash / Recycle Bin",
        hint: "View and restore soft-deleted books",
        keywords: "delete restore recycle bin recover",
    },
    PaletteEntry {
        id: "convert",
        title: "Convert Book Format",
        hint: "Convert to EPUB, TXT, MD, or HTML",
        keywords: "transform export format ebook",
    },
    PaletteEntry {
        id: "polish",
        title: "Polish EPUB Book",
        hint: "Smart punctuation, unused CSS/images, jacket, EPUB 3",
        keywords: "cleanup hyphenate upgrade epub3 smarten",
    },
    PaletteEntry {
        id: "check-library",
        title: "Check Library Health",
        hint: "Scan database, missing formats & orphan folders",
        keywords: "integrity audit verify scan",
    },
    PaletteEntry {
        id: "random-book",
        title: "Pick Random Book",
        hint: "Open a random book from your library",
        keywords: "lucky shuffle surprise",
    },
    PaletteEntry {
        id: "highlights",
        title: "Global Highlights & Notes",
        hint: "Browse annotations across the library",
        keywords: "annotations quotes bookmarks",
    },
    PaletteEntry {
        id: "toggle-tags",
        title: "Toggle Tag Browser Sidebar",
        hint: "Show or hide 9-category Tag Browser",
        keywords: "filter sidebar categories authors tags",
    },
    PaletteEntry {
        id: "toggle-layout",
        title: "Toggle Grid / List Layout",
        hint: "Switch between cover cards and table view",
        keywords: "view table cards grid list",
    },
    PaletteEntry {
        id: "focus-search",
        title: "Focus Library Search",
        hint: "Jump to the Calibre search bar (/)",
        keywords: "find query dsl",
    },
];

fn filtered_palette_entries(query: &str) -> Vec<&'static PaletteEntry> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return PALETTE_ENTRIES.iter().collect();
    }
    PALETTE_ENTRIES
        .iter()
        .filter(|e| {
            e.title.to_ascii_lowercase().contains(&q)
                || e.hint.to_ascii_lowercase().contains(&q)
                || e.keywords.to_ascii_lowercase().contains(&q)
        })
        .collect()
}

fn format_json_preview(val: &Option<serde_json::Value>) -> String {
    match val {
        None | Some(serde_json::Value::Null) => "— (empty)".to_string(),
        Some(serde_json::Value::String(s)) => {
            if s.trim().is_empty() {
                "— (empty)".to_string()
            } else {
                s.clone()
            }
        }
        Some(serde_json::Value::Array(arr)) => {
            let items: Vec<String> = arr
                .iter()
                .map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string()))
                .collect();
            if items.is_empty() {
                "— (empty)".to_string()
            } else {
                items.join(", ")
            }
        }
        Some(other) => other.to_string(),
    }
}

fn diff_field_label(field: &str) -> &'static str {
    match field {
        "title" => "Title",
        "authors" => "Authors",
        "series" => "Series",
        "publisher" => "Publisher",
        "pub_year" => "Publication Year",
        "isbn" => "ISBN",
        "language" => "Language",
        "synopsis" => "Synopsis",
        "tags" => "Tags",
        _ => "Field",
    }
}

fn set_selection_field(sel: &mut ResearchApplySelection, field: &str, val: bool) {
    match field {
        "title" => sel.title = val,
        "authors" => sel.authors = val,
        "series" => sel.series = val,
        "publisher" => sel.publisher = val,
        "pub_year" => sel.pub_year = val,
        "isbn" => sel.isbn = val,
        "language" => sel.language = val,
        "synopsis" => sel.synopsis = val,
        "tags" => sel.tags = val,
        _ => {}
    }
}

fn get_selection_field(sel: &ResearchApplySelection, field: &str) -> bool {
    match field {
        "title" => sel.title,
        "authors" => sel.authors,
        "series" => sel.series,
        "publisher" => sel.publisher,
        "pub_year" => sel.pub_year,
        "isbn" => sel.isbn,
        "language" => sel.language,
        "synopsis" => sel.synopsis,
        "tags" => sel.tags,
        _ => false,
    }
}

// --- Live Calibre Preferences Application Helpers (M33.2) ---

fn normalize_pref_col_key(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "author" | "authors" => "authors".to_string(),
        "tag" | "tags" => "tags".to_string(),
        "format" | "formats" => "formats".to_string(),
        "modified" | "last_modified" | "timestamp" => "timestamp".to_string(),
        "pubdate" | "publication_date" | "published" => "pubdate".to_string(),
        other => other.to_string(),
    }
}

fn is_supported_table_col(key: &str) -> bool {
    matches!(
        key,
        "title"
            | "authors"
            | "series"
            | "rating"
            | "tags"
            | "formats"
            | "publisher"
            | "pubdate"
            | "timestamp"
    )
}

fn default_table_columns() -> Vec<VisibleColumnConfigDto> {
    vec![
        VisibleColumnConfigDto {
            key: "title".to_string(),
            width: 240,
            visible: true,
        },
        VisibleColumnConfigDto {
            key: "authors".to_string(),
            width: 180,
            visible: true,
        },
        VisibleColumnConfigDto {
            key: "series".to_string(),
            width: 150,
            visible: true,
        },
        VisibleColumnConfigDto {
            key: "rating".to_string(),
            width: 96,
            visible: true,
        },
        VisibleColumnConfigDto {
            key: "formats".to_string(),
            width: 100,
            visible: true,
        },
        VisibleColumnConfigDto {
            key: "timestamp".to_string(),
            width: 112,
            visible: true,
        },
    ]
}

fn effective_visible_columns(
    prefs: Option<&CalibrePreferencesBundleDto>,
) -> Vec<VisibleColumnConfigDto> {
    let Some(bundle) = prefs else {
        return default_table_columns();
    };
    if bundle.visible_columns.is_empty() {
        return default_table_columns();
    }
    bundle
        .visible_columns
        .iter()
        .filter(|c| c.visible)
        .filter_map(|c| {
            let key = normalize_pref_col_key(&c.key);
            is_supported_table_col(&key).then(|| VisibleColumnConfigDto {
                key,
                width: c.width.clamp(56, 600),
                visible: true,
            })
        })
        .collect()
}

fn table_col_meta(key: &str) -> (Option<SortColumn>, &'static str) {
    match key {
        "title" => (Some(SortColumn::Title), "Title"),
        "authors" => (Some(SortColumn::Author), "Author"),
        "series" => (Some(SortColumn::Series), "Series"),
        "rating" => (Some(SortColumn::Rating), "Rating"),
        "tags" => (None, "Tags"),
        "formats" => (Some(SortColumn::Format), "Format"),
        "publisher" => (None, "Publisher"),
        "pubdate" => (None, "Pub Date"),
        "timestamp" => (Some(SortColumn::Modified), "Modified"),
        _ => (None, "Column"),
    }
}

fn is_valid_hex_color_css(hex: &str) -> bool {
    let Some(digits) = hex.trim().strip_prefix('#') else {
        return false;
    };
    matches!(digits.len(), 3 | 6 | 8) && digits.chars().all(|c| c.is_ascii_hexdigit())
}

fn json_val_to_plain_text(val: &serde_json::Value) -> String {
    match val {
        serde_json::Value::Null => String::new(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(arr) => arr
            .iter()
            .map(json_val_to_plain_text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        serde_json::Value::Object(_) => val.to_string(),
    }
}

fn book_field_text(book: &BookRecordDto, field: &str) -> String {
    let clean = field.trim().trim_start_matches('#');
    match clean.to_ascii_lowercase().as_str() {
        "title" => book.title.clone(),
        "authors" | "author" => book.authors.join(", "),
        "series" => book.series.clone().unwrap_or_default(),
        "series_index" => {
            if book.series.is_some() {
                format!("{}", book.series_index)
            } else {
                String::new()
            }
        }
        "rating" => book.rating.map(|r| r.to_string()).unwrap_or_default(),
        "tags" | "tag" => book.tags.join(", "),
        "formats" | "format" => book
            .formats
            .iter()
            .map(|f| f.format.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        "publisher" => book.publisher.clone().unwrap_or_default(),
        "pubdate" | "publication_date" => book.pubdate.clone().unwrap_or_default(),
        "timestamp" | "last_modified" | "modified" => book
            .timestamp
            .clone()
            .unwrap_or_else(|| book.last_modified.clone()),
        "languages" | "language" => book.languages.join(", "),
        "comments" => book.comments.clone().unwrap_or_default(),
        "identifiers" => book
            .identifiers
            .iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join(", "),
        other => book
            .custom_columns
            .get(clean)
            .or_else(|| book.custom_columns.get(other))
            .map(json_val_to_plain_text)
            .unwrap_or_default(),
    }
}

fn color_rule_matches(rule: &ColumnColorRuleDto, book: &BookRecordDto) -> bool {
    let actual = book_field_text(book, &rule.condition_field);
    let actual_trim = actual.trim();
    let expected = rule.value.trim();
    match rule.operator {
        ColorRuleOperatorDto::IsEmpty => actual_trim.is_empty(),
        ColorRuleOperatorDto::NotEmpty => !actual_trim.is_empty(),
        ColorRuleOperatorDto::Equals => {
            if let (Ok(a), Ok(b)) = (actual_trim.parse::<f64>(), expected.parse::<f64>()) {
                (a - b).abs() < f64::EPSILON
            } else {
                actual_trim.eq_ignore_ascii_case(expected)
            }
        }
        ColorRuleOperatorDto::NotEquals => {
            if let (Ok(a), Ok(b)) = (actual_trim.parse::<f64>(), expected.parse::<f64>()) {
                (a - b).abs() >= f64::EPSILON
            } else {
                !actual_trim.eq_ignore_ascii_case(expected)
            }
        }
        ColorRuleOperatorDto::Contains => actual_trim
            .to_ascii_lowercase()
            .contains(&expected.to_ascii_lowercase()),
        ColorRuleOperatorDto::StartsWith => actual_trim
            .to_ascii_lowercase()
            .starts_with(&expected.to_ascii_lowercase()),
        ColorRuleOperatorDto::EndsWith => actual_trim
            .to_ascii_lowercase()
            .ends_with(&expected.to_ascii_lowercase()),
        ColorRuleOperatorDto::GreaterThan => {
            if let (Ok(a), Ok(b)) = (actual_trim.parse::<f64>(), expected.parse::<f64>()) {
                a > b
            } else {
                actual_trim.to_ascii_lowercase() > expected.to_ascii_lowercase()
            }
        }
        ColorRuleOperatorDto::LessThan => {
            if let (Ok(a), Ok(b)) = (actual_trim.parse::<f64>(), expected.parse::<f64>()) {
                a < b
            } else {
                actual_trim.to_ascii_lowercase() < expected.to_ascii_lowercase()
            }
        }
        ColorRuleOperatorDto::Regex => {
            if expected.is_empty() {
                false
            } else {
                js_sys::RegExp::new(expected, "i").test(actual_trim)
            }
        }
    }
}

fn is_row_target_rule(rule: &ColumnColorRuleDto) -> bool {
    let c = rule.column.trim();
    c.is_empty() || c == "*" || c.eq_ignore_ascii_case("row") || c.eq_ignore_ascii_case("all")
}

fn find_row_color_rule(
    rules: &[ColumnColorRuleDto],
    book: &BookRecordDto,
) -> Option<(String, Option<String>)> {
    for rule in rules {
        if !is_row_target_rule(rule) {
            continue;
        }
        let hex = rule.color_hex.trim();
        if !is_valid_hex_color_css(hex) {
            continue;
        }
        if color_rule_matches(rule, book) {
            return Some((hex.to_string(), rule.icon_name.clone()));
        }
    }
    None
}

fn find_cell_color_rule(
    rules: &[ColumnColorRuleDto],
    book: &BookRecordDto,
    col_key: &str,
) -> Option<(String, Option<String>)> {
    let target = normalize_pref_col_key(col_key);
    for rule in rules {
        if is_row_target_rule(rule) {
            continue;
        }
        if normalize_pref_col_key(&rule.column) != target {
            continue;
        }
        let hex = rule.color_hex.trim();
        if !is_valid_hex_color_css(hex) {
            continue;
        }
        if color_rule_matches(rule, book) {
            return Some((hex.to_string(), rule.icon_name.clone()));
        }
    }
    None
}

fn shortcut_spec_or_default(
    prefs: Option<&CalibrePreferencesBundleDto>,
    action: &str,
    default_spec: &str,
) -> String {
    prefs
        .and_then(|p| p.keyboard_shortcuts.get(action))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(default_spec)
        .to_string()
}

fn parse_shortcut_spec(spec: &str) -> Option<(bool, bool, bool, String)> {
    let s = spec.trim();
    if s.is_empty() {
        return None;
    }
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut key_part = None::<String>;
    for part in s.split('+') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        match p.to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "cmd" | "meta" => ctrl = true,
            "alt" | "option" => alt = true,
            "shift" => shift = true,
            other => key_part = Some(other.to_string()),
        }
    }
    key_part.map(|k| (ctrl, alt, shift, k))
}

fn event_matches_shortcut(ev: &KeyboardEvent, spec: &str) -> bool {
    let Some((need_ctrl, need_alt, need_shift, key_lower)) = parse_shortcut_spec(spec) else {
        return false;
    };
    let has_ctrl = ev.ctrl_key() || ev.meta_key();
    if has_ctrl != need_ctrl || ev.alt_key() != need_alt {
        return false;
    }
    // Single printable punctuation like "/" may report shift on some layouts; only require shift when requested.
    if need_shift && !ev.shift_key() {
        return false;
    }
    let ev_key = ev.key().to_ascii_lowercase();
    if key_lower == "enter" {
        ev_key == "enter"
    } else if key_lower == "space" {
        ev_key == " "
    } else {
        ev_key == key_lower
    }
}

#[component]
pub fn LibraryView() -> impl IntoView {
    let state = expect_context::<AppState>();
    let announcer = expect_context::<LiveAnnouncer>();
    let navigate = StoredValue::new_local(use_navigate());
    let nav_to = move |path: String| {
        navigate.with_value(|n| n(&path, Default::default()));
    };

    let query = RwSignal::new(String::new());
    let books = RwSignal::new(Vec::<BookRecordDto>::new());
    let total = RwSignal::new(0usize);
    let loading = RwSignal::new(true);
    let error_msg = RwSignal::new(None::<String>);
    let list_mode = RwSignal::new(false);
    let selected = RwSignal::new(None::<BookRecordDto>);
    let quickview_book = RwSignal::new(None::<BookRecordDto>);
    let focused_idx = RwSignal::new(None::<usize>);
    let search_ref = NodeRef::<Input>::new();

    // Cover-size slider (persisted in localStorage)
    let cover_size_px = RwSignal::new(
        crate::state::load_storage(KEY_COVER_SIZE_PX)
            .and_then(|s| s.trim().parse::<i32>().ok())
            .map(clamp_cover_size_px)
            .unwrap_or(COVER_SIZE_DEFAULT_PX),
    );

    // Virtual shelves state (built-ins + user-pinned custom searches in localStorage)
    let active_shelf = RwSignal::new(VirtualShelfKind::AllBooks);
    let custom_shelves = RwSignal::new(load_custom_shelves());
    let pin_shelf_open = RwSignal::new(false);
    let pin_shelf_label = RwSignal::new(String::new());

    // Mihon ecosystem state (categories, membership filter cache, Series Hub drawer)
    let mihon_categories = RwSignal::new(Vec::<MihonCategoryDto>::new());
    let active_category_id = RwSignal::new(None::<i64>);
    let cat_manager_open = RwSignal::new(false);
    let cat_filter_loading = RwSignal::new(false);
    let cat_member_ids = RwSignal::new(BTreeSet::<i64>::new());
    let cat_refresh_tick = RwSignal::new(0u64);
    let series_hub_name = RwSignal::new(None::<String>);

    // Table sorting state
    let sort_col = RwSignal::new(None::<SortColumn>);
    let sort_dir = RwSignal::new(SortDir::Asc);

    // Live Calibre 9.17 preferences (visible columns, coloring rules, keyboard shortcuts)
    let user_prefs = RwSignal::new(Option::<CalibrePreferencesBundleDto>::None);
    let active_table_cols = Memo::new(move |_| {
        let p = user_prefs.get();
        effective_visible_columns(p.as_ref())
    });

    // Context menu state
    let context_menu = RwSignal::new(None::<ContextMenuState>);

    // Inline quick-edit state (table row series editor + Quickview series editor)
    let editing_series_id = RwSignal::new(None::<i64>);
    let editing_series_name = RwSignal::new(String::new());
    let editing_series_index = RwSignal::new(String::new());
    let qv_series_name = RwSignal::new(String::new());
    let qv_series_index = RwSignal::new(String::new());
    let saving_inline_id = RwSignal::new(None::<i64>);

    // Drawer metadata editor state (full metadata + custom columns)
    let edit_title = RwSignal::new(String::new());
    let edit_authors = RwSignal::new(String::new());
    let edit_tags = RwSignal::new(String::new());
    let edit_series = RwSignal::new(String::new());
    let edit_series_index = RwSignal::new(String::new());
    let edit_publisher = RwSignal::new(String::new());
    let edit_languages = RwSignal::new(String::new());
    let edit_comments = RwSignal::new(String::new());
    let edit_identifiers = RwSignal::new(String::new());
    let edit_rating = RwSignal::new(0i64);
    let edit_custom_rows = RwSignal::new(Vec::<CustomColumnEditRow>::new());
    let next_cc_row_id = RwSignal::new(1u64);
    let edit_error = RwSignal::new(None::<String>);
    let saving_meta = RwSignal::new(false);
    let deleting_book = RwSignal::new(false);

    // Bulk selection state + Shift-range anchor
    let selected_ids = RwSignal::new(BTreeSet::<i64>::new());
    let last_clicked_id = RwSignal::new(None::<i64>);
    let last_shift_checkbox = StoredValue::new(false);

    // Upload / Add Book modal state
    let add_modal_open = RwSignal::new(false);
    let add_title = RwSignal::new(String::new());
    let add_authors = RwSignal::new(String::new());
    let add_tags = RwSignal::new(String::new());
    let add_series = RwSignal::new(String::new());
    let add_series_index = RwSignal::new(String::new());
    let add_publisher = RwSignal::new(String::new());
    let add_rating = RwSignal::new(0i64);
    let add_languages = RwSignal::new(String::new());
    let add_comments = RwSignal::new(String::new());
    let add_identifiers = RwSignal::new(String::new());
    let add_custom_rows = RwSignal::new(Vec::<CustomColumnEditRow>::new());
    let add_format = RwSignal::new("EPUB".to_string());
    let add_content_text = RwSignal::new(String::new());
    let add_content_base64 = RwSignal::new(None::<String>);
    let add_format_filename = RwSignal::new(String::new());
    let add_cover_base64 = RwSignal::new(None::<String>);
    let add_cover_preview = RwSignal::new(None::<String>);
    let add_busy = RwSignal::new(false);
    let add_error = RwSignal::new(None::<String>);

    // Bulk Edit modal state
    let bulk_modal_open = RwSignal::new(false);
    let bulk_title = RwSignal::new(String::new());
    let bulk_authors = RwSignal::new(String::new());
    let bulk_replace_tags = RwSignal::new(String::new());
    let bulk_add_tags = RwSignal::new(String::new());
    let bulk_remove_tags = RwSignal::new(String::new());
    let bulk_series_mode = RwSignal::new("unchanged".to_string());
    let bulk_series = RwSignal::new(String::new());
    let bulk_series_index = RwSignal::new(String::new());
    let bulk_publisher_mode = RwSignal::new("unchanged".to_string());
    let bulk_publisher = RwSignal::new(String::new());
    let bulk_comments_mode = RwSignal::new("unchanged".to_string());
    let bulk_comments = RwSignal::new(String::new());
    let bulk_rating_mode = RwSignal::new("unchanged".to_string());
    let bulk_rating = RwSignal::new(0i64);
    let bulk_languages = RwSignal::new(String::new());
    let bulk_add_identifiers = RwSignal::new(String::new());
    let bulk_remove_identifiers = RwSignal::new(String::new());
    let bulk_busy = RwSignal::new(false);
    let bulk_error = RwSignal::new(None::<String>);

    // Trash / Recycle Bin drawer state
    let trash_drawer_open = RwSignal::new(false);
    let trash_loading = RwSignal::new(false);
    let trash_items = RwSignal::new(Vec::<TrashedBookDto>::new());
    let trash_error = RwSignal::new(None::<String>);
    let restoring_id = RwSignal::new(None::<i64>);

    // Convert & EPUB Polish dialog state
    let cp_book = RwSignal::new(None::<BookRecordDto>);
    let cp_tab = RwSignal::new("convert".to_string()); // "convert" | "polish"
    let cp_source_fmt = RwSignal::new(String::new());
    let cp_target_fmt = RwSignal::new("EPUB".to_string());
    let cp_replace = RwSignal::new(true);
    let cp_conv_smarten = RwSignal::new(true);
    let cp_conv_heuristic = RwSignal::new(true);
    let cp_conv_toc = RwSignal::new(true);
    let cp_conv_chapter_regex = RwSignal::new(String::new());
    let cp_conv_css_rules = RwSignal::new(String::new());
    let cp_polish_opts = RwSignal::new(PolishOptionsDto {
        smarten_punctuation: true,
        remove_unused_css: true,
        ..Default::default()
    });
    let cp_busy = RwSignal::new(false);
    let cp_error = RwSignal::new(None::<String>);
    let cp_convert_result = RwSignal::new(None::<ConvertBookResponseDto>);
    let cp_polish_report = RwSignal::new(None::<PolishBookResponseDto>);

    // Command Palette state (Ctrl+K / Ctrl+F1)
    let palette_open = RwSignal::new(false);
    let palette_query = RwSignal::new(String::new());
    let palette_active_idx = RwSignal::new(0usize);
    let palette_input_ref = NodeRef::<Input>::new();

    // Calibre Parity Tools state
    let tag_sidebar_user_toggled = RwSignal::new(false);
    let tag_sidebar_open = RwSignal::new(state.is_wide_or_ultrawide());
    let inspector_docked = RwSignal::new(
        crate::state::load_storage(KEY_LIBRARY_INSPECTOR_DOCKED).as_deref() != Some("false"),
    );
    let inspector_auto_selected = RwSignal::new(false);
    let use_docked_inspector = move || state.is_wide_or_ultrawide() && inspector_docked.get();
    Effect::new(move |_| {
        let wide = state.is_wide_or_ultrawide();
        if !tag_sidebar_user_toggled.get_untracked() {
            tag_sidebar_open.set(wide);
        }
    });
    let hero_collapsed = RwSignal::new(
        match crate::state::load_storage("genesis_hero_collapsed").as_deref() {
            Some("true") => true,
            Some("false") => false,
            _ => tauri_bridge::is_tauri_runtime(),
        },
    );
    let filters_open = RwSignal::new(false);
    let lib_menu_open = RwSignal::new(false);
    let more_menu_open = RwSignal::new(false);
    let formats_guide_open = RwSignal::new(false);
    let tag_categories = RwSignal::new(Vec::<TagBrowserCategoryDto>::new());
    let saved_searches = RwSignal::new(Vec::<SavedSearchDto>::new());
    let save_search_name = RwSignal::new(String::new());
    let catalog_menu_open = RwSignal::new(false);

    let health_modal_open = RwSignal::new(false);
    let health_loading = RwSignal::new(false);
    let health_report = RwSignal::new(None::<LibraryHealthReportDto>);

    let annotations_modal_open = RwSignal::new(false);
    let annotations_loading = RwSignal::new(false);
    let global_annotations = RwSignal::new(Vec::<GlobalAnnotationItemDto>::new());

    // EPUB Book Editor Modal state
    let editor_book = RwSignal::new(None::<BookRecordDto>);
    let editor_files = RwSignal::new(Vec::<EpubEditorEntryDto>::new());
    let editor_active_path = RwSignal::new(String::new());
    let editor_content = RwSignal::new(String::new());
    let editor_busy = RwSignal::new(false);
    let editor_issues = RwSignal::new(Vec::<crate::api_types::BookCheckIssueDto>::new());
    // EPUB Editor Savepoint/Undo/Redo state (path, label, content)
    let editor_savepoints = RwSignal::new(Vec::<(usize, String, String, String)>::new());
    let editor_sp_cursor = RwSignal::new(0usize);
    let editor_sp_next_id = RwSignal::new(1usize);
    let editor_sp_label = RwSignal::new(String::new());

    // Category Notes (notes.db) Modal state
    let notes_modal_open = RwSignal::new(false);
    let notes_list = RwSignal::new(Vec::<CategoryNoteDto>::new());
    let notes_category = RwSignal::new("authors".to_string());
    let notes_item = RwSignal::new(String::new());
    let notes_doc = RwSignal::new(String::new());
    let notes_search = RwSignal::new(String::new());
    let notes_busy = RwSignal::new(false);
    let notes_error = RwSignal::new(None::<String>);

    // Multi-Library Switcher state
    let libraries_active = RwSignal::new(None::<LibraryEntryDto>);
    let libraries_list = RwSignal::new(Vec::<LibraryEntryDto>::new());
    let library_modal_open = RwSignal::new(false);
    let library_path_input = RwSignal::new(String::new());
    let library_create_flag = RwSignal::new(false);
    let library_switch_busy = RwSignal::new(false);
    let library_switch_error = RwSignal::new(None::<String>);

    // AI Research & Cover Studio Drawer state
    let ai_book = RwSignal::new(None::<BookRecordDto>);
    let ai_tab = RwSignal::new("research".to_string()); // "research" | "cover"
    let researching = RwSignal::new(false);
    let research_resp = RwSignal::new(None::<ResearchBookResponseDto>);
    let research_sel = RwSignal::new(ResearchApplySelection {
        polish_epub: true,
        ..Default::default()
    });
    let applying_research = RwSignal::new(false);
    let ai_error = RwSignal::new(None::<String>);

    let cover_prompt = RwSignal::new(String::new());
    let cover_style = RwSignal::new(CoverStylePreset::ClassicEditorial);
    let cover_backend = RwSignal::new(CoverGenBackendChoice::Auto);
    let cover_generating = RwSignal::new(false);
    let cover_candidates = RwSignal::new(Vec::<CoverCandidateDto>::new());
    let cover_applying = RwSignal::new(None::<String>);

    // Derived filtered & sorted book list used consistently by grid, table, range-select, and keyboard nav.
    let visible_books = Memo::new(move |_| {
        let shelf = active_shelf.get();
        let cat_id = active_category_id.get();
        let members = cat_member_ids.get();
        let mut list: Vec<BookRecordDto> = state.reading_progress.with(|progress| {
            books
                .get()
                .into_iter()
                .filter(|b| matches_virtual_shelf(&shelf, b, progress))
                .collect()
        });
        list = filter_books_by_category_ids(list, cat_id, &members, |b| b.id);
        if let Some(col) = sort_col.get() {
            let dir = sort_dir.get();
            list.sort_by(|a, b| compare_books(a, b, col, dir));
        }
        list
    });

    // Recently read / in-progress books matched against loaded library (capped at 6).
    let continue_reading_items = Memo::new(move |_| {
        let loaded = books.get();
        let mut matched: Vec<(BookRecordDto, ReadingProgressRecord)> =
            state.reading_progress.with(|progress| {
                loaded
                    .iter()
                    .filter_map(|book| {
                        let rec = progress.get(&book.id)?;
                        if rec.percent > 0.0 || rec.finished {
                            Some((book.clone(), rec.clone()))
                        } else {
                            None
                        }
                    })
                    .collect()
            });
        matched.sort_by(|a, b| b.1.updated_at_ms.cmp(&a.1.updated_at_ms));
        matched.truncate(6);
        matched
    });

    // Keep desktop status bar counters synchronized with Library state.
    Effect::new(move |_| {
        state.library_book_count.set(books.get().len());
        state.library_selected_count.set(selected_ids.get().len());
    });

    // Wire accessible focus traps across ALL modals & drawers (top-to-bottom priority).
    let top_modal_id = Signal::derive(move || -> Option<&'static str> {
        if palette_open.get() {
            Some("command-palette-modal")
        } else if cp_book.get().is_some() {
            Some("convert-polish-modal")
        } else if bulk_modal_open.get() {
            Some("bulk-edit-modal")
        } else if add_modal_open.get() {
            Some("add-book-modal")
        } else if trash_drawer_open.get() {
            Some("trash-drawer")
        } else if ai_book.get().is_some() {
            Some("ai-studio-drawer")
        } else if editor_book.get().is_some() {
            Some("epub-editor-modal")
        } else if notes_modal_open.get() {
            Some("category-notes-modal")
        } else if library_modal_open.get() {
            Some("library-switcher-modal")
        } else if health_modal_open.get() {
            Some("check-library-modal")
        } else if annotations_modal_open.get() {
            Some("global-annotations-modal")
        } else if cat_manager_open.get() {
            Some("category-manager-modal")
        } else if series_hub_name.get().is_some() {
            Some("series-hub-drawer")
        } else if quickview_book.get().is_some() {
            Some("quickview-drawer")
        } else if selected.get().is_some() && !use_docked_inspector() {
            Some("book-detail-drawer")
        } else {
            None
        }
    });
    for modal_id in [
        "command-palette-modal",
        "convert-polish-modal",
        "bulk-edit-modal",
        "add-book-modal",
        "trash-drawer",
        "ai-studio-drawer",
        "epub-editor-modal",
        "category-notes-modal",
        "library-switcher-modal",
        "check-library-modal",
        "global-annotations-modal",
        "quickview-drawer",
        "book-detail-drawer",
    ] {
        use_focus_trap(
            Signal::derive(move || top_modal_id.get() == Some(modal_id)),
            modal_id,
        );
    }

    let apply_cover_size = move |px: u16| {
        let clamped = clamp_cover_size_px(px as i32);
        cover_size_px.set(clamped);
        crate::state::save_storage(KEY_COVER_SIZE_PX, &clamped.to_string());
    };

    let toggle_sort_column = move |col: SortColumn| {
        if sort_col.get_untracked() == Some(col) {
            sort_dir.update(|d| *d = d.flip());
        } else {
            sort_col.set(Some(col));
            sort_dir.set(col.default_dir());
        }
        focused_idx.set(None);
    };

    let open_quickview = move |book: BookRecordDto| {
        state.cache_book_title(book.id, book.title.clone());
        qv_series_name.set(book.series.clone().unwrap_or_default());
        qv_series_index.set(if book.series.is_some() {
            format!("{}", book.series_index)
        } else {
            String::new()
        });
        quickview_book.set(Some(book));
        announcer.announce_polite("Opened Quickview preview");
    };

    let open_context_menu = move |ev_js: &JsValue, idx: usize, book: BookRecordDto| {
        let (x, y) = event_client_xy(ev_js);
        let (vp_w, vp_h) = viewport_size();
        let (cx, cy) = clamp_menu_position(x, y, 224.0, 320.0, vp_w, vp_h);
        focused_idx.set(Some(idx));
        context_menu.set(Some(ContextMenuState {
            book,
            x: cx,
            y: cy,
        }));
        focus_first_context_menu_item();
    };

    let reveal_book_folder = move |book_id: i64, path: String| {
        spawn_local(async move {
            let args = serde_json::json!({
                "bookId": book_id,
                "path": path,
            });
            match tauri_bridge::invoke::<_, serde_json::Value>(
                tauri_bridge::CMD_REVEAL_BOOK_FOLDER,
                &args,
            )
            .await
            {
                Ok(_) => announcer.announce_polite("Opened book folder"),
                Err(err) => {
                    if state.toasts.try_get_untracked().is_some() {
                        state.push_toast(
                            format!("Could not open book folder: {err}"),
                            ToastKind::Error,
                        );
                    }
                }
            }
        });
    };

    let open_book_in_new_window = move |book_id: i64, title: String| {
        spawn_local(async move {
            let args = serde_json::json!({
                "bookId": book_id,
                "title": title,
            });
            match tauri_bridge::invoke::<_, serde_json::Value>(
                tauri_bridge::CMD_OPEN_BOOK_IN_NEW_WINDOW,
                &args,
            )
            .await
            {
                Ok(_) => announcer.announce_polite("Opened book in new window"),
                Err(err) => {
                    if state.toasts.try_get_untracked().is_some() {
                        state.push_toast(
                            format!("Could not open book in new window: {err}"),
                            ToastKind::Error,
                        );
                    }
                }
            }
        });
    };

    let trigger_native_save = move |url: String, filename: String| {
        let client = state.client();
        let fname_toast = filename.clone();
        spawn_local(async move {
            match fetch_and_save_native(client, url, filename).await {
                Ok(Some(path)) => {
                    let msg = format!("Saved {fname_toast} to {path}");
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                }
                Ok(None) => {}
                Err(err) => {
                    state.push_toast(format!("Save failed: {err}"), ToastKind::Error);
                }
            }
        });
    };

    let apply_updated_book = move |updated: BookRecordDto| {
        books.update(|list| {
            if let Some(slot) = list.iter_mut().find(|b| b.id == updated.id) {
                *slot = updated.clone();
            }
        });
        if selected.get_untracked().as_ref().map(|b| b.id) == Some(updated.id) {
            selected.set(Some(updated.clone()));
            edit_rating.set(updated.rating.unwrap_or(0));
            edit_series.set(updated.series.clone().unwrap_or_default());
            edit_series_index.set(if updated.series.is_some() {
                format!("{}", updated.series_index)
            } else {
                String::new()
            });
        }
        if quickview_book.get_untracked().as_ref().map(|b| b.id) == Some(updated.id) {
            qv_series_name.set(updated.series.clone().unwrap_or_default());
            qv_series_index.set(if updated.series.is_some() {
                format!("{}", updated.series_index)
            } else {
                String::new()
            });
            quickview_book.set(Some(updated));
        }
    };

    let quick_update_rating = move |book_id: i64, new_rating: Option<i64>| {
        let client = state.client();
        saving_inline_id.set(Some(book_id));
        let req = UpdateBookRequestDto {
            rating: Some(new_rating),
            ..Default::default()
        };
        spawn_local(async move {
            match crud_put::<_, BookRecordDto>(&client, &format!("/api/books/{book_id}"), &req).await {
                Ok(updated) => {
                    apply_updated_book(updated);
                    let msg = match new_rating {
                        Some(r) => format!("Updated rating to {}/5 stars", r / 2),
                        None => "Cleared rating".to_string(),
                    };
                    announcer.announce_polite(&msg);
                }
                Err(err) => {
                    state.push_toast(format!("Rating update failed: {err}"), ToastKind::Error);
                }
            }
            saving_inline_id.set(None);
        });
    };

    let fetch_books = move |q_str: String| {
        let client = state.client();
        loading.set(true);
        error_msg.set(None);
        spawn_local(async move {
            let arg = {
                let t = q_str.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.to_string())
                }
            };
            match client.list_books(arg.as_deref()).await {
                Ok(resp) => {
                    state.mark_online();
                    if arg.is_none() {
                        state.first_library_book_id.set(resp.books.first().map(|b| b.id));
                    }
                    for b in &resp.books {
                        state.cache_book_title(b.id, b.title.clone());
                    }
                    total.set(resp.total);
                    books.set(resp.books);
                    focused_idx.set(None);
                }
                Err(err) => {
                    if is_network_error(&err) {
                        state.mark_offline(err.clone());
                    }
                    error_msg.set(Some(err));
                }
            }
            loading.set(false);
        });
    };

    let fetch_tag_browser = move || {
        let client = state.client();
        spawn_local(async move {
            if let Ok(resp) = client.get_tag_browser().await {
                tag_categories.set(resp.categories);
            }
        });
    };

    let quick_update_series = move |book_id: i64, raw_series: String, raw_idx: String| {
        let client = state.client();
        let trimmed = raw_series.trim().to_string();
        let series = if trimmed.is_empty() {
            Some(None)
        } else {
            Some(Some(trimmed.clone()))
        };
        let series_index = if trimmed.is_empty() {
            None
        } else {
            raw_idx.trim().parse::<f64>().ok().or(Some(1.0))
        };
        saving_inline_id.set(Some(book_id));
        let req = UpdateBookRequestDto {
            series,
            series_index,
            ..Default::default()
        };
        spawn_local(async move {
            match crud_put::<_, BookRecordDto>(&client, &format!("/api/books/{book_id}"), &req).await {
                Ok(updated) => {
                    apply_updated_book(updated);
                    editing_series_id.set(None);
                    let msg = if trimmed.is_empty() {
                        "Cleared series".to_string()
                    } else {
                        format!("Updated series to {trimmed}")
                    };
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                    fetch_tag_browser();
                }
                Err(err) => {
                    state.push_toast(format!("Series update failed: {err}"), ToastKind::Error);
                }
            }
            saving_inline_id.set(None);
        });
    };

    let fetch_saved_searches = move || {
        let client = state.client();
        spawn_local(async move {
            if let Ok(resp) = client.list_saved_searches().await {
                saved_searches.set(resp.searches);
            }
        });
    };

    let fetch_libraries = move || {
        let client = state.client();
        spawn_local(async move {
            if let Ok(resp) = client.list_libraries().await {
                libraries_active.set(Some(resp.active));
                libraries_list.set(resp.libraries);
            }
        });
    };

    let fetch_notes = move |cat: String, q_str: String| {
        let client = state.client();
        notes_busy.set(true);
        notes_error.set(None);
        spawn_local(async move {
            let cat_opt = {
                let t = cat.trim();
                if t.is_empty() || t == "all" { None } else { Some(t.to_string()) }
            };
            let q_opt = {
                let t = q_str.trim();
                if t.is_empty() { None } else { Some(t.to_string()) }
            };
            match client.list_notes(cat_opt.as_deref(), q_opt.as_deref()).await {
                Ok(resp) => notes_list.set(resp.notes),
                Err(e) => notes_error.set(Some(e)),
            }
            notes_busy.set(false);
        });
    };

    let open_notes_modal = move |category: String, item: String| {
        let cat = if category.trim().is_empty() { "authors".to_string() } else { category.trim().to_ascii_lowercase() };
        let it = item.trim().to_string();
        notes_category.set(cat.clone());
        notes_item.set(it.clone());
        notes_doc.set(String::new());
        notes_error.set(None);
        notes_modal_open.set(true);
        fetch_notes(cat.clone(), notes_search.get_untracked());
        if !it.is_empty() {
            let client = state.client();
            spawn_local(async move {
                if let Ok(n) = client.get_note(&cat, &it).await {
                    notes_doc.set(n.doc);
                }
            });
        }
        announcer.announce_polite("Opened Category Notes dialog");
    };

    let do_switch_library = move |path: String, create: bool| {
        let client = state.client();
        library_switch_busy.set(true);
        library_switch_error.set(None);
        spawn_local(async move {
            let req = SwitchLibraryRequestDto { path, create };
            match client.switch_library(&req).await {
                Ok(resp) => {
                    let active_name = resp.active.name.clone();
                    libraries_active.set(Some(resp.active));
                    libraries_list.set(resp.libraries);
                    library_modal_open.set(false);
                    library_path_input.set(String::new());
                    library_create_flag.set(false);
                    selected.set(None);
                    quickview_book.set(None);
                    context_menu.set(None);
                    selected_ids.set(BTreeSet::new());
                    last_clicked_id.set(None);
                    fetch_books(String::new());
                    fetch_saved_searches();
                    fetch_tag_browser();
                    state.push_toast(format!("Switched library to {active_name}"), ToastKind::Ok);
                    announcer.announce_polite(&format!("Switched library to {active_name}"));
                }
                Err(e) => {
                    library_switch_error.set(Some(e.clone()));
                    state.push_toast(format!("Library switch failed: {e}"), ToastKind::Error);
                }
            }
            library_switch_busy.set(false);
        });
    };

    let fetch_user_prefs = move || {
        let client = state.client();
        spawn_local(async move {
            if let Ok(bundle) = fetch_preferences(&client).await {
                user_prefs.set(Some(bundle));
            }
        });
    };

    let fetch_categories = move || {
        let client = state.client();
        spawn_local(async move {
            if let Ok(resp) = client.list_categories().await {
                let mut list = resp.categories;
                sort_categories_for_display(&mut list);
                mihon_categories.set(list);
            }
        });
    };

    // Fetch book memberships when a specific Mihon category tab is selected.
    Effect::new(move |_| {
        let cat_opt = active_category_id.get();
        let _tick = cat_refresh_tick.get();
        let loaded_ids: Vec<i64> = books.get().into_iter().map(|b| b.id).collect();
        let Some(target_cat) = cat_opt else {
            cat_member_ids.set(BTreeSet::new());
            cat_filter_loading.set(false);
            return;
        };
        let client = state.client();
        cat_filter_loading.set(true);
        spawn_local(async move {
            let mut matched = BTreeSet::new();
            for bid in loaded_ids {
                if active_category_id.get_untracked() != Some(target_cat) {
                    return;
                }
                if let Ok(resp) = client.get_book_categories(bid).await
                    && resp.category_ids.contains(&target_cat)
                {
                    matched.insert(bid);
                }
            }
            if active_category_id.get_untracked() == Some(target_cat) {
                cat_member_ids.set(matched);
                cat_filter_loading.set(false);
            }
        });
    });

    Effect::new(move |_| {
        let _base = state.api_base_url.get();
        let _refresh = state.library_refresh_tick.get();
        if state.is_desktop_runtime.get() && !state.desktop_bootstrap_done.get() {
            return;
        }
        fetch_books(query.get_untracked());
        fetch_saved_searches();
        fetch_categories();
        fetch_tag_browser();
        fetch_libraries();
        fetch_user_prefs();
    });

    let open_book = move |book: BookRecordDto| {
        state.cache_book_title(book.id, book.title.clone());
        edit_title.set(book.title.clone());
        edit_authors.set(book.authors.join(", "));
        edit_tags.set(book.tags.join(", "));
        edit_series.set(book.series.clone().unwrap_or_default());
        edit_series_index.set(if book.series.is_some() {
            format!("{}", book.series_index)
        } else {
            String::new()
        });
        edit_publisher.set(book.publisher.clone().unwrap_or_default());
        edit_languages.set(book.languages.join(", "));
        edit_comments.set(book.comments.clone().unwrap_or_default());
        edit_identifiers.set(format_kv_lines(&book.identifiers));
        edit_rating.set(book.rating.unwrap_or(0));
        let mut next_id = next_cc_row_id.get_untracked();
        let rows = custom_rows_from_book(&book, &mut next_id);
        next_cc_row_id.set(next_id);
        edit_custom_rows.set(rows);
        edit_error.set(None);
        selected.set(Some(book));
    };

    // Auto-select the first book once on Wide/Ultrawide when the inspector is docked so 0 clicks are needed.
    Effect::new(move |_| {
        let docked = use_docked_inspector();
        let list = books.get();
        if docked
            && !inspector_auto_selected.get_untracked()
            && selected.get_untracked().is_none()
            && let Some(first) = list.first().cloned()
        {
            inspector_auto_selected.set(true);
            open_book(first);
        }
    });

    let pick_library_folder_native = move |close_modal: bool| {
        if !tauri_bridge::is_tauri_runtime() {
            library_switch_error.set(None);
            library_modal_open.set(true);
            return;
        }
        library_switch_busy.set(true);
        library_switch_error.set(None);
        spawn_local(async move {
            match tauri_bridge::invoke_empty::<Option<serde_json::Value>>(
                tauri_bridge::CMD_PICK_LIBRARY_FOLDER,
            )
            .await
            {
                Ok(Some(val)) => {
                    if let Some(path) = tauri_bridge::extract_library_switched_path(&val) {
                        library_path_input.set(path.clone());
                        state.desktop_library_path.set(Some(path.clone()));
                        state.push_toast(format!("Switched library to {path}"), ToastKind::Ok);
                        announcer.announce_polite(&format!("Switched library to {path}"));
                    }
                    if close_modal {
                        library_modal_open.set(false);
                    }
                    selected.set(None);
                    quickview_book.set(None);
                    context_menu.set(None);
                    selected_ids.set(BTreeSet::new());
                    last_clicked_id.set(None);
                    fetch_libraries();
                    fetch_books(String::new());
                    fetch_saved_searches();
                    fetch_tag_browser();
                }
                Ok(None) => {}
                Err(err) => {
                    let msg = format!("Could not open folder picker: {err}");
                    library_switch_error.set(Some(msg.clone()));
                    state.push_toast(msg, ToastKind::Error);
                }
            }
            library_switch_busy.set(false);
        });
    };

    let import_books_native_or_modal = move || {
        if !tauri_bridge::is_tauri_runtime() {
            add_error.set(None);
            add_modal_open.set(true);
            return;
        }
        spawn_local(async move {
            match tauri_bridge::invoke_empty::<Option<serde_json::Value>>(
                tauri_bridge::CMD_PICK_BOOK_FILES,
            )
            .await
            {
                Ok(Some(val)) => {
                    let msg = if let Ok(res) =
                        serde_json::from_value::<tauri_bridge::DesktopImportResult>(val)
                    {
                        res.summary_message(res.book_ids.len())
                    } else {
                        "Book import completed".to_string()
                    };
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                    fetch_books(query.get_untracked());
                    fetch_tag_browser();
                }
                Ok(None) => {}
                Err(err) => {
                    state.push_toast(format!("Could not import books: {err}"), ToastKind::Error);
                }
            }
        });
    };

    let fetch_trash = move || {
        let client = state.client();
        trash_loading.set(true);
        trash_error.set(None);
        spawn_local(async move {
            match crud_get::<TrashListResponseDto>(&client, "/api/trash").await {
                Ok(resp) => trash_items.set(resp.books),
                Err(e) => trash_error.set(Some(e)),
            }
            trash_loading.set(false);
        });
    };

    let open_trash_drawer = move || {
        trash_drawer_open.set(true);
        fetch_trash();
        announcer.announce_polite("Opened Trash and Recycle Bin drawer");
    };

    let open_add_modal = move || {
        add_title.set(String::new());
        add_authors.set(String::new());
        add_tags.set(String::new());
        add_series.set(String::new());
        add_series_index.set(String::new());
        add_publisher.set(String::new());
        add_rating.set(0);
        add_languages.set(String::new());
        add_comments.set(String::new());
        add_identifiers.set(String::new());
        add_custom_rows.set(Vec::new());
        add_format.set("EPUB".to_string());
        add_content_text.set(String::new());
        add_content_base64.set(None);
        add_format_filename.set(String::new());
        add_cover_base64.set(None);
        add_cover_preview.set(None);
        add_error.set(None);
        add_modal_open.set(true);
        announcer.announce_polite("Opened Add Book dialog");
    };

    let open_bulk_modal = move || {
        bulk_title.set(String::new());
        bulk_authors.set(String::new());
        bulk_replace_tags.set(String::new());
        bulk_add_tags.set(String::new());
        bulk_remove_tags.set(String::new());
        bulk_series_mode.set("unchanged".to_string());
        bulk_series.set(String::new());
        bulk_series_index.set(String::new());
        bulk_publisher_mode.set("unchanged".to_string());
        bulk_publisher.set(String::new());
        bulk_comments_mode.set("unchanged".to_string());
        bulk_comments.set(String::new());
        bulk_rating_mode.set("unchanged".to_string());
        bulk_rating.set(0);
        bulk_languages.set(String::new());
        bulk_add_identifiers.set(String::new());
        bulk_remove_identifiers.set(String::new());
        bulk_error.set(None);
        bulk_modal_open.set(true);
        announcer.announce_polite("Opened Bulk Edit dialog");
    };

    let open_convert_polish = move |book: BookRecordDto, tab: &'static str| {
        cp_tab.set(tab.to_string());
        cp_source_fmt.set(
            book.formats
                .first()
                .map(|f| f.format.to_ascii_uppercase())
                .unwrap_or_default(),
        );
        cp_target_fmt.set("EPUB".to_string());
        cp_replace.set(true);
        cp_error.set(None);
        cp_convert_result.set(None);
        cp_polish_report.set(None);
        cp_book.set(Some(book));
        announcer.announce_polite("Opened Convert and EPUB Polish dialog");
    };

    let open_palette = move || {
        palette_query.set(String::new());
        palette_active_idx.set(0);
        palette_open.set(true);
        announcer.announce_polite("Opened Command Palette");
        spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(15).await;
            if let Some(inp) = palette_input_ref.get_untracked() {
                let _ = inp.focus();
            }
        });
    };

    // Respond to native Tauri menu Command Palette toggle (`genesis://menu-action`).
    let last_palette_tick = RwSignal::new(state.command_palette_tick.get_untracked());
    Effect::new(move |_| {
        let tick = state.command_palette_tick.get();
        if tick != last_palette_tick.get_untracked() {
            last_palette_tick.set(tick);
            if palette_open.get_untracked() {
                palette_open.set(false);
            } else {
                open_palette();
            }
        }
    });

    let select_range_to = move |target_id: i64| {
        let ordered: Vec<i64> = visible_books.get_untracked().iter().map(|b| b.id).collect();
        let anchor = last_clicked_id.get_untracked();
        let range = compute_shift_range_ids(&ordered, anchor, target_id);
        let count = range.len();
        selected_ids.update(|set| {
            for id in range {
                set.insert(id);
            }
        });
        last_clicked_id.set(Some(target_id));
        announcer.announce_polite(&format!("Selected range of {count} book(s)"));
    };

    let toggle_book_selected = move |book_id: i64| {
        selected_ids.update(|set| {
            if !set.remove(&book_id) {
                set.insert(book_id);
            }
        });
        last_clicked_id.set(Some(book_id));
    };

    let open_ai_drawer = move |book: BookRecordDto, tab: &'static str| {
        ai_tab.set(tab.to_string());
        research_resp.set(None);
        ai_error.set(None);
        cover_candidates.set(Vec::new());
        cover_prompt.set(format!(
            "Editorial book cover illustration for {} by {}",
            book.title,
            book.primary_author()
        ));
        ai_book.set(Some(book));
        announcer.announce_polite("Opened AI Research and Cover Studio dialog");
    };

    let open_editor_modal = move |book: BookRecordDto| {
        let bid = book.id;
        editor_book.set(Some(book));
        editor_files.set(Vec::new());
        editor_active_path.set(String::new());
        editor_content.set(String::new());
        editor_issues.set(Vec::new());
        editor_savepoints.set(Vec::new());
        editor_sp_cursor.set(0);
        editor_sp_next_id.set(1);
        editor_sp_label.set(String::new());
        editor_busy.set(true);
        let client = state.client();
        spawn_local(async move {
            match client.editor_list_files(bid).await {
                Ok(resp) => {
                    editor_files.set(resp.entries);
                }
                Err(e) => {
                    state.push_toast(format!("EPUB Editor unavailable: {e}"), ToastKind::Error);
                }
            }
            editor_busy.set(false);
        });
    };

    let on_check_library = move |_| {
        health_modal_open.set(true);
        health_loading.set(true);
        health_report.set(None);
        let client = state.client();
        spawn_local(async move {
            match client.check_library().await {
                Ok(rep) => health_report.set(Some(rep)),
                Err(e) => state.push_toast(format!("Library check failed: {e}"), ToastKind::Error),
            }
            health_loading.set(false);
        });
    };

    let on_open_annotations = move |_| {
        annotations_modal_open.set(true);
        annotations_loading.set(true);
        let client = state.client();
        spawn_local(async move {
            match client.list_global_annotations().await {
                Ok(resp) => global_annotations.set(resp.annotations),
                Err(e) => state.push_toast(format!("Could not load highlights: {e}"), ToastKind::Error),
            }
            annotations_loading.set(false);
        });
    };

    let on_random_book = move |_| {
        let client = state.client();
        spawn_local(async move {
            match client.random_book().await {
                Ok(resp) => {
                    announcer.announce_polite(&format!("Picked random book: {}", resp.book.title));
                    open_book(resp.book);
                }
                Err(e) => state.push_toast(format!("Random book failed: {e}"), ToastKind::Error),
            }
        });
    };

    let run_random_book_action = move || {
        let client = state.client();
        spawn_local(async move {
            match client.random_book().await {
                Ok(resp) => {
                    announcer.announce_polite(&format!("Picked random book: {}", resp.book.title));
                    open_book(resp.book);
                }
                Err(e) => state.push_toast(format!("Random book failed: {e}"), ToastKind::Error),
            }
        });
    };

    let run_check_library_action = move || {
        health_modal_open.set(true);
        health_loading.set(true);
        health_report.set(None);
        let client = state.client();
        spawn_local(async move {
            match client.check_library().await {
                Ok(rep) => health_report.set(Some(rep)),
                Err(e) => state.push_toast(format!("Library check failed: {e}"), ToastKind::Error),
            }
            health_loading.set(false);
        });
    };

    let run_open_annotations_action = move || {
        annotations_modal_open.set(true);
        annotations_loading.set(true);
        let client = state.client();
        spawn_local(async move {
            match client.list_global_annotations().await {
                Ok(resp) => global_annotations.set(resp.annotations),
                Err(e) => state.push_toast(format!("Could not load highlights: {e}"), ToastKind::Error),
            }
            annotations_loading.set(false);
        });
    };

    let execute_palette_action = move |action_id: &str| {
        palette_open.set(false);
        match action_id {
            "add-book" => open_add_modal(),
            "edit-metadata" => {
                if let Some(b) = selected.get_untracked().or_else(|| books.get_untracked().first().cloned()) {
                    open_book(b);
                } else {
                    state.push_toast("No book available to edit", ToastKind::Info);
                }
            }
            "bulk-edit" => {
                if selected_ids.get_untracked().is_empty() {
                    if let Some(b) = selected.get_untracked().or_else(|| books.get_untracked().first().cloned()) {
                        selected_ids.update(|s| {
                            s.insert(b.id);
                        });
                    }
                }
                if selected_ids.get_untracked().is_empty() {
                    state.push_toast("Select at least one book for bulk edit", ToastKind::Info);
                } else {
                    open_bulk_modal();
                }
            }
            "trash" => open_trash_drawer(),
            "convert" => {
                if let Some(b) = selected.get_untracked().or_else(|| books.get_untracked().first().cloned()) {
                    open_convert_polish(b, "convert");
                } else {
                    state.push_toast("Select a book to convert", ToastKind::Info);
                }
            }
            "polish" => {
                let target = selected
                    .get_untracked()
                    .or_else(|| {
                        books.get_untracked().into_iter().find(|b| {
                            b.formats.iter().any(|f| f.format.eq_ignore_ascii_case("EPUB"))
                        })
                    })
                    .or_else(|| books.get_untracked().first().cloned());
                if let Some(b) = target {
                    open_convert_polish(b, "polish");
                } else {
                    state.push_toast("Select an EPUB book to polish", ToastKind::Info);
                }
            }
            "check-library" => run_check_library_action(),
            "random-book" => run_random_book_action(),
            "highlights" => run_open_annotations_action(),
            "toggle-tags" => {
                tag_sidebar_user_toggled.set(true);
                tag_sidebar_open.update(|v| *v = !*v);
            }
            "toggle-layout" => list_mode.update(|v| *v = !*v),
            "focus-search" => {
                if let Some(input) = search_ref.get_untracked() {
                    let _ = input.focus();
                }
            }
            _ => {}
        }
    };

    // Keyboard navigation: `Ctrl+K` / `Ctrl+F1` Command Palette, `Ctrl+A` select-all visible,
    // `/` focuses search, `j`/`k` + Arrow keys 2D grid nav, `Home`/`End`, `Q` Quickview,
    // `Enter` opens detail drawer, `Esc` closes context menu / modals / drawers.
    let listener = window_event_listener(leptos::ev::keydown, move |ev: KeyboardEvent| {
        let prefs_snap = user_prefs.get_untracked();
        let palette_spec =
            shortcut_spec_or_default(prefs_snap.as_ref(), "command_palette", "Ctrl+k");
        let select_all_spec =
            shortcut_spec_or_default(prefs_snap.as_ref(), "select_all", "Ctrl+a");
        // Command Palette shortcut works globally even inside inputs.
        if event_matches_shortcut(&ev, &palette_spec)
            || ((ev.ctrl_key() || ev.meta_key()) && ev.key() == "F1")
        {
            ev.prevent_default();
            context_menu.set(None);
            if palette_open.get_untracked() {
                palette_open.set(false);
            } else {
                open_palette();
            }
            return;
        }
        // `Ctrl+A` / `Cmd+A` (or custom override) selects all visible books outside inputs/modals.
        if event_matches_shortcut(&ev, &select_all_spec) {
            let in_input = ev
                .target()
                .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok())
                .is_some_and(|el| {
                    let tag = el.tag_name().to_ascii_lowercase();
                    tag == "input" || tag == "textarea" || tag == "select" || el.is_content_editable()
                });
            if !in_input
                && top_modal_id.get_untracked().is_none()
                && !state.shortcuts_open.get_untracked()
                && context_menu.get_untracked().is_none()
            {
                let ids: BTreeSet<i64> = visible_books.get_untracked().iter().map(|b| b.id).collect();
                if !ids.is_empty() {
                    ev.prevent_default();
                    let count = ids.len();
                    selected_ids.set(ids);
                    announcer.announce_polite(&format!("Selected all {count} visible book(s)"));
                }
            }
            return;
        }
        if ev.ctrl_key() || ev.meta_key() || ev.alt_key() {
            return;
        }
        if ev.key() == "Escape" {
            if context_menu.get_untracked().is_some() {
                ev.prevent_default();
                context_menu.set(None);
                return;
            }
            if palette_open.get_untracked() {
                ev.prevent_default();
                palette_open.set(false);
                return;
            }
            if cp_book.get_untracked().is_some() {
                ev.prevent_default();
                cp_book.set(None);
                return;
            }
            if bulk_modal_open.get_untracked() {
                ev.prevent_default();
                bulk_modal_open.set(false);
                return;
            }
            if add_modal_open.get_untracked() {
                ev.prevent_default();
                add_modal_open.set(false);
                return;
            }
            if trash_drawer_open.get_untracked() {
                ev.prevent_default();
                trash_drawer_open.set(false);
                return;
            }
            if ai_book.get_untracked().is_some() {
                ev.prevent_default();
                ai_book.set(None);
                return;
            }
            if editor_book.get_untracked().is_some() {
                ev.prevent_default();
                editor_book.set(None);
                return;
            }
            if notes_modal_open.get_untracked() {
                ev.prevent_default();
                notes_modal_open.set(false);
                return;
            }
            if library_modal_open.get_untracked() {
                ev.prevent_default();
                library_modal_open.set(false);
                return;
            }
            if health_modal_open.get_untracked() {
                ev.prevent_default();
                health_modal_open.set(false);
                return;
            }
            if cat_manager_open.get_untracked() {
                ev.prevent_default();
                cat_manager_open.set(false);
                return;
            }
            if series_hub_name.get_untracked().is_some() {
                ev.prevent_default();
                series_hub_name.set(None);
                return;
            }
            if annotations_modal_open.get_untracked() {
                ev.prevent_default();
                annotations_modal_open.set(false);
                return;
            }
            if quickview_book.get_untracked().is_some() {
                ev.prevent_default();
                quickview_book.set(None);
                return;
            }
            if selected.get_untracked().is_some() && !use_docked_inspector() {
                ev.prevent_default();
                selected.set(None);
                return;
            }
            if editing_series_id.get_untracked().is_some() {
                ev.prevent_default();
                editing_series_id.set(None);
                return;
            }
            if catalog_menu_open.get_untracked()
                || more_menu_open.get_untracked()
                || lib_menu_open.get_untracked()
            {
                catalog_menu_open.set(false);
                more_menu_open.set(false);
                lib_menu_open.set(false);
                formats_guide_open.set(false);
                return;
            }
        }
        if context_menu.get_untracked().is_some() {
            match ev.key().as_str() {
                "ArrowDown" => {
                    ev.prevent_default();
                    step_context_menu_focus(true);
                }
                "ArrowUp" => {
                    ev.prevent_default();
                    step_context_menu_focus(false);
                }
                _ => {}
            }
            return;
        }
        if palette_open.get_untracked() {
            let items = filtered_palette_entries(&palette_query.get_untracked());
            match ev.key().as_str() {
                "ArrowDown" => {
                    if !items.is_empty() {
                        ev.prevent_default();
                        palette_active_idx.update(|i| *i = (*i + 1) % items.len());
                    }
                }
                "ArrowUp" => {
                    if !items.is_empty() {
                        ev.prevent_default();
                        palette_active_idx.update(|i| {
                            *i = if *i == 0 { items.len() - 1 } else { *i - 1 };
                        });
                    }
                }
                "Enter" => {
                    let idx = palette_active_idx.get_untracked();
                    if let Some(entry) = items.get(idx) {
                        ev.prevent_default();
                        execute_palette_action(entry.id);
                    }
                }
                _ => {}
            }
            return;
        }
        if let Some(target) = ev.target()
            && let Some(el) = target.dyn_ref::<web_sys::HtmlElement>()
        {
            let tag = el.tag_name().to_ascii_lowercase();
            if tag == "input" || tag == "textarea" || tag == "select" {
                return;
            }
        }
        if state.shortcuts_open.get_untracked()
            || add_modal_open.get_untracked()
            || bulk_modal_open.get_untracked()
            || cp_book.get_untracked().is_some()
            || trash_drawer_open.get_untracked()
            || notes_modal_open.get_untracked()
            || library_modal_open.get_untracked()
            || health_modal_open.get_untracked()
            || annotations_modal_open.get_untracked()
            || editor_book.get_untracked().is_some()
            || ai_book.get_untracked().is_some()
        {
            return;
        }
        let focus_search_spec = shortcut_spec_or_default(prefs_snap.as_ref(), "focus_search", "/");
        let next_book_spec = shortcut_spec_or_default(prefs_snap.as_ref(), "next_book", "j");
        let prev_book_spec = shortcut_spec_or_default(prefs_snap.as_ref(), "prev_book", "k");
        let quickview_spec = shortcut_spec_or_default(prefs_snap.as_ref(), "quickview", "q");
        let open_book_spec = shortcut_spec_or_default(prefs_snap.as_ref(), "open_book", "Enter");
        let toggle_view_spec = shortcut_spec_or_default(prefs_snap.as_ref(), "toggle_view", "");

        if event_matches_shortcut(&ev, &focus_search_spec) {
            if let Some(input) = search_ref.get_untracked() {
                ev.prevent_default();
                let _ = input.focus();
            }
            return;
        }
        if event_matches_shortcut(&ev, &next_book_spec) {
            let list = visible_books.get_untracked();
            if let Some(next) = step_grid_index(focused_idx.get_untracked(), list.len(), 1, "ArrowRight") {
                ev.prevent_default();
                focused_idx.set(Some(next));
                scroll_book_into_view(next);
                if use_docked_inspector()
                    && let Some(book) = list.get(next).cloned()
                {
                    open_book(book);
                }
            }
            return;
        }
        if event_matches_shortcut(&ev, &prev_book_spec) {
            let list = visible_books.get_untracked();
            if let Some(prev) = step_grid_index(focused_idx.get_untracked(), list.len(), 1, "ArrowLeft") {
                ev.prevent_default();
                focused_idx.set(Some(prev));
                scroll_book_into_view(prev);
                if use_docked_inspector()
                    && let Some(book) = list.get(prev).cloned()
                {
                    open_book(book);
                }
            }
            return;
        }
        if !ev.ctrl_key() && !ev.meta_key() && !ev.alt_key() && ev.key().eq_ignore_ascii_case("i") {
            let target_book = focused_idx
                .get_untracked()
                .and_then(|i| visible_books.get_untracked().get(i).cloned())
                .or_else(|| selected.get_untracked());
            if let Some(book) = target_book {
                ev.prevent_default();
                open_book(book);
            }
            return;
        }
        if event_matches_shortcut(&ev, &quickview_spec) {
            if quickview_book.get_untracked().is_some() {
                ev.prevent_default();
                quickview_book.set(None);
            } else {
                let target_book = focused_idx
                    .get_untracked()
                    .and_then(|i| visible_books.get_untracked().get(i).cloned())
                    .or_else(|| selected.get_untracked())
                    .or_else(|| visible_books.get_untracked().first().cloned());
                if let Some(book) = target_book {
                    ev.prevent_default();
                    open_quickview(book);
                }
            }
            return;
        }
        if !toggle_view_spec.is_empty() && event_matches_shortcut(&ev, &toggle_view_spec) {
            ev.prevent_default();
            list_mode.update(|m| *m = !*m);
            return;
        }
        if event_matches_shortcut(&ev, &open_book_spec) {
            let on_interactive = ev
                .target()
                .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok())
                .is_some_and(|el| {
                    let tag = el.tag_name().to_ascii_lowercase();
                    tag == "button" || tag == "a"
                });
            if !on_interactive
                && (selected.get_untracked().is_none() || use_docked_inspector())
                && quickview_book.get_untracked().is_none()
                && ai_book.get_untracked().is_none()
                && let Some(i) = focused_idx.get_untracked()
                && let Some(book) = visible_books.get_untracked().get(i).cloned()
            {
                ev.prevent_default();
                nav_to(format!("/read/{}", book.id));
            }
            return;
        }
        match ev.key().as_str() {
            "ArrowRight" | "ArrowLeft" | "ArrowDown" | "ArrowUp" | "Home" | "End" => {
                if (selected.get_untracked().is_none() || use_docked_inspector())
                    && quickview_book.get_untracked().is_none()
                {
                    let list = visible_books.get_untracked();
                    let cols = if list_mode.get_untracked() {
                        1
                    } else {
                        measure_grid_columns()
                    };
                    if let Some(next) = step_grid_index(focused_idx.get_untracked(), list.len(), cols, ev.key().as_str()) {
                        ev.prevent_default();
                        focused_idx.set(Some(next));
                        scroll_book_into_view(next);
                        if use_docked_inspector()
                            && let Some(book) = list.get(next).cloned()
                        {
                            open_book(book);
                        }
                    }
                }
            }
            _ => {}
        }
    });
    on_cleanup(move || listener.remove());

    let on_search_submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        fetch_books(query.get_untracked());
    };

    let on_chip_click = move |token: &'static str| {
        let next = toggle_search_token(&query.get_untracked(), token);
        query.set(next.clone());
        fetch_books(next);
    };

    let on_save_search = move |_| {
        let q = query.get_untracked().trim().to_string();
        if q.is_empty() {
            state.push_toast("Enter a search query first to save it", ToastKind::Info);
            return;
        }
        let name = {
            let n = save_search_name.get_untracked().trim().to_string();
            if n.is_empty() {
                q.chars().take(24).collect::<String>()
            } else {
                n
            }
        };
        let client = state.client();
        spawn_local(async move {
            match client.save_search(&SavedSearchDto { name: name.clone(), query: q }).await {
                Ok(_) => {
                    save_search_name.set(String::new());
                    state.push_toast(format!("Saved search '{name}'"), ToastKind::Ok);
                    fetch_saved_searches();
                }
                Err(e) => state.push_toast(format!("Could not save search: {e}"), ToastKind::Error),
            }
        });
    };

    let on_save_metadata = move |_| {
        let Some(book) = selected.get_untracked() else {
            return;
        };
        edit_error.set(None);
        let custom_columns = match build_custom_columns_map(&edit_custom_rows.get_untracked()) {
            Ok(m) => m,
            Err(e) => {
                edit_error.set(Some(e));
                return;
            }
        };
        let title = edit_title.get_untracked().trim().to_string();
        let authors = parse_csv_list(&edit_authors.get_untracked());
        let tags = parse_tag_list(&edit_tags.get_untracked());
        let series_trim = edit_series.get_untracked().trim().to_string();
        let series = if series_trim.is_empty() {
            Some(None)
        } else {
            Some(Some(series_trim))
        };
        let series_index = edit_series_index
            .get_untracked()
            .trim()
            .parse::<f64>()
            .ok();
        let pub_trim = edit_publisher.get_untracked().trim().to_string();
        let publisher = if pub_trim.is_empty() {
            Some(None)
        } else {
            Some(Some(pub_trim))
        };
        let comments_trim = edit_comments.get_untracked().trim().to_string();
        let comments = if comments_trim.is_empty() {
            Some(None)
        } else {
            Some(Some(comments_trim))
        };
        let rating_val = edit_rating.get_untracked();
        let rating = if rating_val > 0 {
            Some(Some(rating_val))
        } else {
            Some(None)
        };
        let languages = parse_csv_list(&edit_languages.get_untracked());
        let identifiers = parse_kv_lines(&edit_identifiers.get_untracked());

        let req = UpdateBookRequestDto {
            title: if title.is_empty() { None } else { Some(title) },
            authors: Some(authors),
            tags: Some(tags),
            series,
            series_index,
            publisher,
            comments,
            rating,
            languages: Some(languages),
            identifiers: Some(identifiers),
            custom_columns,
        };
        let client = state.client();
        saving_meta.set(true);
        spawn_local(async move {
            match crud_put::<_, BookRecordDto>(&client, &format!("/api/books/{}", book.id), &req).await {
                Ok(updated) => {
                    books.update(|list| {
                        if let Some(slot) = list.iter_mut().find(|b| b.id == updated.id) {
                            *slot = updated.clone();
                        }
                    });
                    selected.set(Some(updated.clone()));
                    let mut next_id = next_cc_row_id.get_untracked();
                    let rows = custom_rows_from_book(&updated, &mut next_id);
                    next_cc_row_id.set(next_id);
                    edit_custom_rows.set(rows);
                    state.push_toast("Full metadata & custom columns saved", ToastKind::Ok);
                    announcer.announce_polite("Book metadata saved");
                    fetch_tag_browser();
                }
                Err(err) => {
                    edit_error.set(Some(err.clone()));
                    state.push_toast(format!("Metadata save failed: {err}"), ToastKind::Error);
                }
            }
            saving_meta.set(false);
        });
    };

    let on_delete_book = move |book_id: i64| {
        let client = state.client();
        deleting_book.set(true);
        spawn_local(async move {
            match crud_delete::<TrashedBookDto>(&client, &format!("/api/books/{book_id}")).await {
                Ok(trashed) => {
                    books.update(|list| list.retain(|b| b.id != book_id));
                    total.update(|t| *t = t.saturating_sub(1));
                    selected_ids.update(|s| {
                        s.remove(&book_id);
                    });
                    if last_clicked_id.get_untracked() == Some(book_id) {
                        last_clicked_id.set(None);
                    }
                    if quickview_book.get_untracked().as_ref().map(|b| b.id) == Some(book_id) {
                        quickview_book.set(None);
                    }
                    if selected.get_untracked().as_ref().map(|b| b.id) == Some(book_id) {
                        selected.set(None);
                    }
                    let msg = format!("Moved '{}' to Trash", trashed.title);
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                    fetch_tag_browser();
                }
                Err(e) => {
                    state.push_toast(format!("Delete failed: {e}"), ToastKind::Error);
                }
            }
            deleting_book.set(false);
        });
    };

    let on_create_book = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        add_error.set(None);
        let custom_columns = match build_custom_columns_map(&add_custom_rows.get_untracked()) {
            Ok(m) => m,
            Err(e) => {
                add_error.set(Some(e));
                return;
            }
        };
        let title_raw = add_title.get_untracked().trim().to_string();
        let fmt_raw = add_format.get_untracked().trim().to_ascii_uppercase();
        let b64 = add_content_base64.get_untracked();
        let txt = {
            let t = add_content_text.get_untracked();
            if t.trim().is_empty() { None } else { Some(t) }
        };
        if title_raw.is_empty() && b64.is_none() && txt.is_none() {
            add_error.set(Some("Enter a title or upload a book file/text to infer metadata.".to_string()));
            return;
        }
        let series_trim = add_series.get_untracked().trim().to_string();
        let pub_trim = add_publisher.get_untracked().trim().to_string();
        let comments_trim = add_comments.get_untracked().trim().to_string();
        let rating_val = add_rating.get_untracked();
        let req = CreateBookRequestDto {
            title: if title_raw.is_empty() { None } else { Some(title_raw) },
            authors: parse_csv_list(&add_authors.get_untracked()),
            tags: parse_tag_list(&add_tags.get_untracked()),
            series: if series_trim.is_empty() { None } else { Some(series_trim) },
            series_index: add_series_index.get_untracked().trim().parse::<f64>().ok(),
            publisher: if pub_trim.is_empty() { None } else { Some(pub_trim) },
            comments: if comments_trim.is_empty() { None } else { Some(comments_trim) },
            rating: if rating_val > 0 { Some(rating_val) } else { None },
            languages: parse_csv_list(&add_languages.get_untracked()),
            identifiers: parse_kv_lines(&add_identifiers.get_untracked()),
            custom_columns,
            format: if (b64.is_some() || txt.is_some()) && !fmt_raw.is_empty() {
                Some(fmt_raw)
            } else {
                None
            },
            content_base64: b64,
            content_text: txt,
            cover_base64: add_cover_base64.get_untracked(),
        };
        let client = state.client();
        add_busy.set(true);
        spawn_local(async move {
            match crud_post::<_, BookRecordDto>(&client, "/api/books", &req).await {
                Ok(created) => {
                    let msg = format!("Added '{}'", created.title);
                    add_modal_open.set(false);
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                    fetch_books(query.get_untracked());
                    fetch_tag_browser();
                }
                Err(e) => add_error.set(Some(e)),
            }
            add_busy.set(false);
        });
    };

    let on_bulk_edit_submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let ids: Vec<i64> = selected_ids.get_untracked().into_iter().collect();
        if ids.is_empty() {
            bulk_error.set(Some("No books selected.".to_string()));
            return;
        }
        bulk_error.set(None);
        let t = bulk_title.get_untracked().trim().to_string();
        let a = parse_csv_list(&bulk_authors.get_untracked());
        let rt = bulk_replace_tags.get_untracked().trim().to_string();
        let series = match bulk_series_mode.get_untracked().as_str() {
            "set" => {
                let v = bulk_series.get_untracked().trim().to_string();
                if v.is_empty() { None } else { Some(Some(v)) }
            }
            "clear" => Some(None),
            _ => None,
        };
        let publisher = match bulk_publisher_mode.get_untracked().as_str() {
            "set" => {
                let v = bulk_publisher.get_untracked().trim().to_string();
                if v.is_empty() { None } else { Some(Some(v)) }
            }
            "clear" => Some(None),
            _ => None,
        };
        let comments = match bulk_comments_mode.get_untracked().as_str() {
            "set" => Some(Some(bulk_comments.get_untracked())),
            "clear" => Some(None),
            _ => None,
        };
        let rating = match bulk_rating_mode.get_untracked().as_str() {
            "set" => Some(Some(bulk_rating.get_untracked())),
            "clear" => Some(None),
            _ => None,
        };
        let langs = parse_csv_list(&bulk_languages.get_untracked());
        let req = BulkEditRequestDto {
            book_ids: ids,
            title: if t.is_empty() { None } else { Some(t) },
            authors: if a.is_empty() { None } else { Some(a) },
            replace_tags: if rt.is_empty() {
                None
            } else {
                Some(parse_tag_list(&rt))
            },
            add_tags: parse_tag_list(&bulk_add_tags.get_untracked()),
            remove_tags: parse_tag_list(&bulk_remove_tags.get_untracked()),
            series,
            series_index: bulk_series_index.get_untracked().trim().parse::<f64>().ok(),
            publisher,
            comments,
            rating,
            languages: if langs.is_empty() { None } else { Some(langs) },
            add_identifiers: parse_kv_lines(&bulk_add_identifiers.get_untracked()),
            remove_identifiers: parse_csv_list(&bulk_remove_identifiers.get_untracked()),
        };
        let client = state.client();
        bulk_busy.set(true);
        spawn_local(async move {
            match crud_post::<_, BulkEditResponseDto>(&client, "/api/books/bulk-edit", &req).await {
                Ok(resp) => {
                    let map: BTreeMap<i64, BookRecordDto> =
                        resp.books.into_iter().map(|b| (b.id, b)).collect();
                    books.update(|list| {
                        for slot in list.iter_mut() {
                            if let Some(upd) = map.get(&slot.id) {
                                *slot = upd.clone();
                            }
                        }
                    });
                    if let Some(cur) = selected.get_untracked()
                        && let Some(upd) = map.get(&cur.id)
                    {
                        selected.set(Some(upd.clone()));
                    }
                    if let Some(cur) = quickview_book.get_untracked()
                        && let Some(upd) = map.get(&cur.id)
                    {
                        quickview_book.set(Some(upd.clone()));
                    }
                    bulk_modal_open.set(false);
                    let msg = format!("Bulk edited {} book(s)", resp.updated);
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                    fetch_tag_browser();
                }
                Err(e) => bulk_error.set(Some(e)),
            }
            bulk_busy.set(false);
        });
    };

    let on_restore_book = move |book_id: i64| {
        let client = state.client();
        restoring_id.set(Some(book_id));
        trash_error.set(None);
        spawn_local(async move {
            match crud_post_empty::<BookRecordDto>(&client, &format!("/api/books/{book_id}/restore")).await {
                Ok(restored) => {
                    trash_items.update(|list| list.retain(|b| b.id != book_id));
                    let msg = format!("Restored '{}'", restored.title);
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                    fetch_books(query.get_untracked());
                    fetch_tag_browser();
                }
                Err(e) => trash_error.set(Some(e)),
            }
            restoring_id.set(None);
        });
    };

    let on_run_convert = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let Some(book) = cp_book.get_untracked() else {
            return;
        };
        cp_error.set(None);
        cp_convert_result.set(None);
        let src = {
            let s = cp_source_fmt.get_untracked().trim().to_string();
            if s.is_empty() { None } else { Some(s) }
        };
        let regex_opt = {
            let r = cp_conv_chapter_regex.get_untracked().trim().to_string();
            if r.is_empty() { None } else { Some(r) }
        };
        let req = ConvertBookRequestDto {
            source_format: src,
            target_format: cp_target_fmt.get_untracked(),
            options: ConvertOptionsDto {
                smarten_punctuation: cp_conv_smarten.get_untracked(),
                heuristic_cleanup: cp_conv_heuristic.get_untracked(),
                css_transform_rules: parse_kv_lines(&cp_conv_css_rules.get_untracked()),
                chapter_regex: regex_opt,
                generate_toc: cp_conv_toc.get_untracked(),
            },
            replace: cp_replace.get_untracked(),
        };
        let client = state.client();
        cp_busy.set(true);
        spawn_local(async move {
            match crud_post::<_, ConvertBookResponseDto>(
                &client,
                &format!("/api/books/{}/convert", book.id),
                &req,
            )
            .await
            {
                Ok(res) => {
                    let msg = format!(
                        "Converted {} → {} ({})",
                        res.source_format,
                        res.target_format,
                        format_bytes(res.size_bytes as u64)
                    );
                    cp_convert_result.set(Some(res));
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                    fetch_books(query.get_untracked());
                }
                Err(e) => cp_error.set(Some(e)),
            }
            cp_busy.set(false);
        });
    };

    let on_run_polish = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let Some(book) = cp_book.get_untracked() else {
            return;
        };
        cp_error.set(None);
        cp_polish_report.set(None);
        let opts = cp_polish_opts.get_untracked();
        let client = state.client();
        cp_busy.set(true);
        spawn_local(async move {
            match crud_post::<_, PolishBookResponseDto>(
                &client,
                &format!("/api/books/{}/polish", book.id),
                &opts,
            )
            .await
            {
                Ok(res) => {
                    let msg = format!(
                        "Polished EPUB ({}, {} smartened)",
                        format_bytes(res.size_bytes as u64),
                        res.report.smartened_files
                    );
                    cp_polish_report.set(Some(res));
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                    fetch_books(query.get_untracked());
                }
                Err(e) => cp_error.set(Some(e)),
            }
            cp_busy.set(false);
        });
    };

    let on_run_research = move |_| {
        let Some(book) = ai_book.get_untracked() else {
            return;
        };
        let client = state.client();
        researching.set(true);
        ai_error.set(None);
        spawn_local(async move {
            let req = ResearchBookRequestDto {
                model: None,
                include_excerpt: Some(true),
                use_open_library: Some(true),
            };
            match client.research_book(book.id, &req).await {
                Ok(resp) => {
                    if !resp.research.cover_art_brief.visual_prompt.trim().is_empty() {
                        cover_prompt.set(resp.research.cover_art_brief.visual_prompt.clone());
                    }
                    research_resp.set(Some(resp));
                    announcer.announce_polite("AI book research complete. Review proposed changes below.");
                }
                Err(e) => {
                    ai_error.set(Some(format!("AI Research failed: {e}")));
                }
            }
            researching.set(false);
        });
    };

    let on_apply_research = move |_| {
        let Some(book) = ai_book.get_untracked() else {
            return;
        };
        let Some(resp) = research_resp.get_untracked() else {
            return;
        };
        let client = state.client();
        let selection = research_sel.get_untracked();
        applying_research.set(true);
        ai_error.set(None);
        spawn_local(async move {
            let req = ApplyResearchRequestDto {
                research: resp.research,
                selection,
            };
            match client.apply_book_research(book.id, &req).await {
                Ok(applied) => {
                    books.update(|list| {
                        if let Some(slot) = list.iter_mut().find(|b| b.id == applied.book.id) {
                            *slot = applied.book.clone();
                        }
                    });
                    if selected.get_untracked().as_ref().map(|b| b.id) == Some(applied.book.id) {
                        selected.set(Some(applied.book.clone()));
                    }
                    ai_book.set(Some(applied.book));
                    let msg = format!(
                        "Applied {} field(s){}",
                        applied.applied_fields.len(),
                        if applied.polished_epub { " + polished EPUB" } else { "" }
                    );
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                    fetch_tag_browser();
                }
                Err(e) => ai_error.set(Some(format!("Apply failed: {e}"))),
            }
            applying_research.set(false);
        });
    };

    let on_generate_covers = move |_| {
        let Some(book) = ai_book.get_untracked() else {
            return;
        };
        let client = state.client();
        cover_generating.set(true);
        ai_error.set(None);
        let prompt = cover_prompt.get_untracked();
        let style = cover_style.get_untracked();
        let backend = cover_backend.get_untracked();
        spawn_local(async move {
            let mut brief = CoverArtBrief::default();
            if !prompt.trim().is_empty() {
                brief.visual_prompt = prompt;
            }
            brief.art_style = style.display_name().to_string();
            let req = CoverGenerateRequestDto {
                style: Some(style),
                backend: Some(backend),
                count: Some(2),
                overlay_typography: Some(true),
                brief: Some(brief),
                ..Default::default()
            };
            match client.generate_book_cover(book.id, &req).await {
                Ok(resp) => {
                    let cnt = resp.candidates.len();
                    cover_candidates.set(resp.candidates);
                    announcer.announce_polite(&format!("Generated {cnt} accessible cover option(s)"));
                }
                Err(e) => ai_error.set(Some(format!("Cover generation failed: {e}"))),
            }
            cover_generating.set(false);
        });
    };

    // Shared metadata, quick-actions, formats & inline editor content used by both the
    // docked Wide/Ultrawide inspector (#book-detail-inspector) and the modal drawer (#book-detail-drawer).
    let render_book_detail_inner = move |book: BookRecordDto, is_docked: bool| {
        let book_ai = book.clone();
        let book_cov = book.clone();
        let book_edit = book.clone();
        let book_conv = book.clone();
        let book_polish = book.clone();
        let read_href = format!("/read/{}", book.id);
        let studio_href = format!("/studio/{}", book.id);
        let client = state.client();
        let book_id = book.id;
        let read_cta_label = move || {
            state.reading_progress.with(|map| match map.get(&book_id) {
                Some(rec) if rec.percent > 0.0 && !rec.finished => {
                    format!("▶ Resume · {:.0}%", rec.percent.clamp(0.0, 100.0))
                }
                _ => "📖 Read Book".to_string(),
            })
        };
        let cover_src = move || {
            state.api_url(&format!("/api/books/{book_id}/cover"))
        };
        let has_custom = !book.custom_columns.is_empty();
        let custom_entries: Vec<(String, String)> = book
            .custom_columns
            .iter()
            .map(|(k, v)| (k.clone(), v.to_string()))
            .collect();
        let formats = book.formats.clone();
        let has_epub = formats.iter().any(|f| f.format.eq_ignore_ascii_case("EPUB"));
        let has_cover_drawer = book.has_cover;
        let cover_alt_drawer = format_book_cover_alt(&book);
        let book_path_reveal = book.path.clone();
        let book_title_window = book.title.clone();
        let close_aria = if is_docked {
            "Hide inspector"
        } else {
            "Close drawer"
        };

        view! {
            <div class="drawer-header">
                <div>
                    <h2 style="margin:0;font-family:var(--font-serif);font-size:1.35rem;">{book.title.clone()}</h2>
                    <div class="muted">{book.primary_author()}</div>
                </div>
                <button
                    type="button"
                    class="btn btn-ghost btn-sm"
                    aria-label=close_aria
                    on:click=move |_| {
                        if is_docked {
                            inspector_docked.set(false);
                            crate::state::save_storage(KEY_LIBRARY_INSPECTOR_DOCKED, "false");
                        }
                        selected.set(None);
                    }
                >"×"</button>
            </div>

            <div class="drawer-body">
                // Primary Reading & Studio CTA bar right at the top under Title/Author
                <div class="inspector-primary-actions">
                    <A href=read_href attr:class="btn btn-primary inspector-read-cta">{read_cta_label}</A>
                    <A href=studio_href attr:class="btn btn-sm">"◉ Studio"</A>
                    <Show when=move || state.is_desktop_runtime.get()>
                        <button
                            type="button"
                            class="btn btn-sm"
                            title="Open book in a new window"
                            on:click={
                                let t = book_title_window.clone();
                                move |_| open_book_in_new_window(book_id, t.clone())
                            }
                        >"🪟 New Window"</button>
                    </Show>
                </div>

                <div class="row" style="align-items:flex-start;gap:14px;flex-wrap:nowrap;">
                    <Show when=move || has_cover_drawer>
                        <img
                            src=cover_src
                            alt=cover_alt_drawer.clone()
                            style="width:92px;aspect-ratio:2/3;object-fit:cover;border-radius:8px;border:1px solid var(--border);flex-shrink:0;"
                        />
                    </Show>
                    <div class="meta-grid" style="flex:1;">
                        <span class="meta-key">"Series"</span>
                        <span>
                            {match book.series.clone() {
                                Some(s) => {
                                    let s_btn = s.clone();
                                    let idx = book.series_index;
                                    view! {
                                        <button
                                            type="button"
                                            class="mihon-series-pill-btn"
                                            title="Open Series Hub"
                                            on:click=move |_| series_hub_name.set(Some(s_btn.clone()))
                                        >
                                            {format!("{s} #{idx}")}
                                        </button>
                                    }.into_any()
                                }
                                None => view! { <span>"—"</span> }.into_any(),
                            }}
                        </span>
                        <span class="meta-key">"Publisher"</span>
                        <span>{book.publisher.clone().unwrap_or_else(|| "—".to_string())}</span>
                        <span class="meta-key">"Languages"</span>
                        <span>{if book.languages.is_empty() { "—".to_string() } else { book.languages.join(", ") }}</span>
                        <span class="meta-key">"UUID"</span>
                        <span class="mono subtle">{book.sync_uuid()}</span>
                    </div>
                </div>

                <BookMihonControls
                    book_id=book_id
                    series_name=book.series.clone()
                    all_categories=mihon_categories.into()
                    on_open_series=Callback::new(move |s: String| series_hub_name.set(Some(s)))
                    on_membership_changed=Callback::new(move |_| {
                        fetch_categories();
                        cat_refresh_tick.update(|t| *t = t.wrapping_add(1));
                    })
                />

                {book.comments.clone().filter(|c| !c.trim().is_empty()).map(|c| view! {
                    <div class="card" style="padding:12px;font-family:var(--font-serif);font-size:0.95rem;">
                        {c}
                    </div>
                })}

                <div>
                    <div class="panel-title mb-1">"Formats & Downloads"</div>
                    <div class="chip-row">
                        {let dl_title = book.title.clone();
                        formats.into_iter().map(|fmt| {
                            let href = client.format_url(book_id, &fmt.format);
                            let size = format_bytes(fmt.uncompressed_size.max(0) as u64);
                            let fname = sanitize_download_filename(&dl_title, &fmt.format);
                            let label = format!("↓ {} ({size})", fmt.format);
                            if tauri_bridge::is_tauri_runtime() {
                                view! {
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        on:click=move |_| trigger_native_save(href.clone(), fname.clone())
                                    >
                                        {label}
                                    </button>
                                }.into_any()
                            } else {
                                view! {
                                    <a class="btn btn-sm" href=href target="_blank" rel="noopener">
                                        {label}
                                    </a>
                                }.into_any()
                            }
                        }).collect_view()}
                    </div>
                </div>

                // Quick Tools: AI Research & Cover + Convert/Polish + EPUB Editor + Folder + Trash
                <div class="row" style="gap:6px;flex-wrap:wrap;">
                    <button type="button" class="btn btn-sm" on:click=move |_| open_ai_drawer(book_ai.clone(), "research")>
                        "✨ AI Research & Cover"
                    </button>
                    <button type="button" class="btn btn-sm" on:click=move |_| open_ai_drawer(book_cov.clone(), "cover")>
                        "🎨 Cover Studio"
                    </button>
                    <button type="button" class="btn btn-sm" on:click=move |_| open_convert_polish(book_conv.clone(), "convert")>
                        "↻ Convert"
                    </button>
                    {has_epub.then(|| view! {
                        <button type="button" class="btn btn-sm" on:click=move |_| open_convert_polish(book_polish.clone(), "polish")>
                            "✨ Polish EPUB"
                        </button>
                    })}
                    {has_epub.then(|| view! {
                        <span class="sr-label-inline">
                            <button type="button" class="btn btn-sm" on:click=move |_| open_editor_modal(book_edit.clone())>
                                "✎ Edit Book (EPUB)"
                            </button>
                            <HelpTip term="EPUB Editor" />
                        </span>
                    })}
                    <Show when=move || state.is_desktop_runtime.get()>
                        <button
                            type="button"
                            class="btn btn-sm"
                            aria-label="Open book folder in file manager"
                            on:click={
                                let path = book_path_reveal.clone();
                                move |_| reveal_book_folder(book_id, path.clone())
                            }
                        >
                            "📂 Open Book Folder"
                        </button>
                    </Show>
                    <button
                        type="button"
                        class="btn btn-sm"
                        disabled=deleting_book
                        aria-label="Move book to trash"
                        on:click=move |_| on_delete_book(book_id)
                    >
                        {move || if deleting_book.get() { "Moving…" } else { "🗑 Move to Trash" }}
                    </button>
                </div>

                <Show when=move || has_custom>
                    <div>
                        <div class="panel-title mb-1">"Custom Columns"</div>
                        <div class="meta-grid">
                            {custom_entries.clone().into_iter().map(|(k, v)| view! {
                                <span class="meta-key">{k}</span>
                                <span class="mono">{v}</span>
                            }).collect_view()}
                        </div>
                    </div>
                </Show>

                <TrackerPanel
                    book_id=Signal::derive(move || book_id)
                    series_name=Signal::derive({
                        let s = book.series.clone();
                        move || s.clone()
                    })
                />

                <details class="inspector-meta-disclosure">
                    <summary>"Edit Full Metadata & Custom Columns"</summary>
                    <div class="stack inspector-meta-disclosure-body">
                    <Show when=move || edit_error.get().is_some()>
                        <div class="banner banner-error" role="alert">
                            {move || edit_error.get().unwrap_or_default()}
                        </div>
                    </Show>
                    <div class="field">
                        <label for="drawer-title">"Title"</label>
                        <input
                            id="drawer-title"
                            class="input"
                            type="text"
                            prop:value=edit_title
                            on:input=move |ev| edit_title.set(event_target_value(&ev))
                        />
                    </div>
                    <div class="field">
                        <label for="drawer-authors">"Authors (comma-separated)"</label>
                        <input
                            id="drawer-authors"
                            class="input"
                            type="text"
                            prop:value=edit_authors
                            on:input=move |ev| edit_authors.set(event_target_value(&ev))
                        />
                    </div>
                    <div class="field">
                        <label for="drawer-tags">"Tags (comma-separated)"</label>
                        <input
                            id="drawer-tags"
                            class="input"
                            type="text"
                            prop:value=edit_tags
                            on:input=move |ev| edit_tags.set(event_target_value(&ev))
                        />
                    </div>
                    <div class="row" style="gap:8px;flex-wrap:wrap;">
                        <div class="field" style="flex:2;min-width:140px;">
                            <label for="drawer-series">"Series"</label>
                            <input
                                id="drawer-series"
                                class="input"
                                type="text"
                                prop:value=edit_series
                                on:input=move |ev| edit_series.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field" style="flex:1;min-width:80px;">
                            <label for="drawer-series-index">"Index"</label>
                            <input
                                id="drawer-series-index"
                                class="input"
                                type="number"
                                step="0.5"
                                prop:value=edit_series_index
                                on:input=move |ev| edit_series_index.set(event_target_value(&ev))
                            />
                        </div>
                    </div>
                    <div class="row" style="gap:8px;flex-wrap:wrap;">
                        <div class="field" style="flex:1;min-width:130px;">
                            <label for="drawer-publisher">"Publisher"</label>
                            <input
                                id="drawer-publisher"
                                class="input"
                                type="text"
                                prop:value=edit_publisher
                                on:input=move |ev| edit_publisher.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field" style="flex:1;min-width:110px;">
                            <label for="drawer-languages">"Languages (CSV)"</label>
                            <input
                                id="drawer-languages"
                                class="input"
                                type="text"
                                placeholder="eng, fra"
                                prop:value=edit_languages
                                on:input=move |ev| edit_languages.set(event_target_value(&ev))
                            />
                        </div>
                    </div>
                    <div class="field">
                        <label for="drawer-rating">"Rating (0–10 half-stars)"</label>
                        <select
                            id="drawer-rating"
                            class="select"
                            prop:value=move || edit_rating.get().to_string()
                            on:change=move |ev| {
                                if let Ok(v) = event_target_value(&ev).parse::<i64>() {
                                    edit_rating.set(v);
                                }
                            }
                        >
                            <option value="0">"Unrated"</option>
                            <option value="2">"★ (1/5)"</option>
                            <option value="4">"★★ (2/5)"</option>
                            <option value="6">"★★★ (3/5)"</option>
                            <option value="8">"★★★★ (4/5)"</option>
                            <option value="10">"★★★★★ (5/5)"</option>
                        </select>
                    </div>
                    <div class="field">
                        <label for="drawer-comments">"Comments / Synopsis"</label>
                        <textarea
                            id="drawer-comments"
                            class="textarea"
                            rows="3"
                            prop:value=edit_comments
                            on:input=move |ev| edit_comments.set(event_target_value(&ev))
                        />
                    </div>
                    <div class="field">
                        <label for="drawer-identifiers">"Identifiers (one key: value per line)"</label>
                        <textarea
                            id="drawer-identifiers"
                            class="textarea mono"
                            rows="2"
                            placeholder="isbn: 9780141439518"
                            prop:value=edit_identifiers
                            on:input=move |ev| edit_identifiers.set(event_target_value(&ev))
                        />
                    </div>

                    <div class="stack" style="gap:6px;">
                        <div class="row-between">
                            <strong style="font-size:0.84rem;">"Custom Columns Editor"</strong>
                            <button
                                type="button"
                                class="btn btn-sm"
                                on:click=move |_| {
                                    let id = next_cc_row_id.get_untracked();
                                    next_cc_row_id.set(id + 1);
                                    edit_custom_rows.update(|rows| {
                                        rows.push(CustomColumnEditRow {
                                            id,
                                            label: String::new(),
                                            kind: "text".to_string(),
                                            value_text: String::new(),
                                        });
                                    });
                                }
                            >"+ Add Column"</button>
                        </div>
                        <For
                            each=move || edit_custom_rows.get()
                            key=|r| r.id
                            children=move |row| {
                                let rid = row.id;
                                let lbl_id = format!("edit-cc-label-{rid}");
                                let typ_id = format!("edit-cc-type-{rid}");
                                let val_id = format!("edit-cc-val-{rid}");
                                view! {
                                    <div class="row" style="gap:6px;align-items:center;flex-wrap:wrap;">
                                        <input
                                            id=lbl_id
                                            class="input input-sm mono"
                                            style="flex:1;min-width:90px;"
                                            type="text"
                                            aria-label="Custom column label"
                                            placeholder="label"
                                            prop:value=row.label
                                            on:input=move |ev| {
                                                let v = event_target_value(&ev);
                                                edit_custom_rows.update(|list| {
                                                    if let Some(item) = list.iter_mut().find(|x| x.id == rid) {
                                                        item.label = v;
                                                    }
                                                });
                                            }
                                        />
                                        <select
                                            id=typ_id
                                            class="select"
                                            style="width:105px;"
                                            aria-label="Custom column type"
                                            prop:value=row.kind
                                            on:change=move |ev| {
                                                let v = event_target_value(&ev);
                                                edit_custom_rows.update(|list| {
                                                    if let Some(item) = list.iter_mut().find(|x| x.id == rid) {
                                                        item.kind = v;
                                                    }
                                                });
                                            }
                                        >
                                            <option value="text">"Text"</option>
                                            <option value="multiple">"Multiple"</option>
                                            <option value="int">"Int"</option>
                                            <option value="float">"Float"</option>
                                            <option value="bool">"Bool"</option>
                                            <option value="rating">"Rating"</option>
                                            <option value="date_time">"DateTime"</option>
                                            <option value="series">"Series#idx"</option>
                                            <option value="null">"Clear (Null)"</option>
                                        </select>
                                        <input
                                            id=val_id
                                            class="input input-sm"
                                            style="flex:1;min-width:95px;"
                                            type="text"
                                            aria-label="Custom column value"
                                            placeholder="value"
                                            prop:value=row.value_text
                                            on:input=move |ev| {
                                                let v = event_target_value(&ev);
                                                edit_custom_rows.update(|list| {
                                                    if let Some(item) = list.iter_mut().find(|x| x.id == rid) {
                                                        item.value_text = v;
                                                    }
                                                });
                                            }
                                        />
                                        <button
                                            type="button"
                                            class="btn btn-ghost btn-sm"
                                            aria-label="Remove custom column row"
                                            on:click=move |_| {
                                                edit_custom_rows.update(|list| list.retain(|x| x.id != rid));
                                            }
                                        >"×"</button>
                                    </div>
                                }
                            }
                        />
                    </div>

                    <div>
                        <button type="button" class="btn btn-sm btn-primary" disabled=saving_meta on:click=on_save_metadata>
                            {move || if saving_meta.get() { "Saving…" } else { "Save Full Metadata" }}
                        </button>
                    </div>
                    </div>
                </details>
            </div>
        }
    };

    view! {
        <div>
            <Show when=move || !hero_collapsed.get()>
                <section class="genesis-hero" aria-label="Genesis welcome banner">
                    <img
                        class="genesis-hero-img"
                        src="/brand/genesis-hero-banner.png"
                        alt="Gilded chronicle tome beneath celestial laurel arches and a constellation-lit twilight sky"
                    />
                    <div class="genesis-hero-scrim">
                        <div>
                            <div class="genesis-hero-eyebrow">"As I've Written"</div>
                            <h1 class="genesis-hero-title">"Genesis"</h1>
                            <p class="genesis-hero-tagline">
                                "Your Living Chronicle · E-Books, Audiobooks & Local AI Studio"
                            </p>
                        </div>
                        <button
                            type="button"
                            class="btn btn-sm genesis-hero-dismiss"
                            aria-label="Hide welcome banner"
                            on:click=move |_| {
                                hero_collapsed.set(true);
                                crate::state::save_storage("genesis_hero_collapsed", "true");
                            }
                        >"Hide Banner"</button>
                    </div>
                </section>
            </Show>
            <Show when=move || hero_collapsed.get()>
                <div class="genesis-hero-strip">
                    <span class="genesis-hero-strip-title">"Genesis · Your Living Chronicle"</span>
                    <button
                        type="button"
                        class="btn btn-ghost btn-sm"
                        aria-label="Expand welcome banner"
                        on:click=move |_| {
                            hero_collapsed.set(false);
                            crate::state::save_storage("genesis_hero_collapsed", "false");
                        }
                    >"Show Banner"</button>
                </div>
            </Show>
            <div class="library-toolbar library-toolbar-compact">
                // Row 1: Search + Primary CTA (+ Add Book) + Platform-aware Command Palette trigger
                <form class="search-row library-toolbar-row-primary" on:submit=on_search_submit>
                    <div class="search-input-wrap">
                        <input
                            node_ref=search_ref
                            class="input"
                            type="search"
                            aria-label="Search library"
                            placeholder="Search title or Calibre query (/ to focus): author:Tolkien tag:fantasy rating:>=8"
                            prop:value=query
                            on:input=move |ev| query.set(event_target_value(&ev))
                        />
                        <Show when=move || !query.get().is_empty()>
                            <button
                                type="button"
                                class="btn btn-ghost btn-sm search-clear"
                                on:click=move |_| {
                                    query.set(String::new());
                                    fetch_books(String::new());
                                }
                            >"Clear"</button>
                        </Show>
                    </div>
                    <button type="submit" class="btn btn-sm">"Search"</button>
                    <button type="button" class="btn btn-primary btn-sm" on:click=move |_| open_add_modal()>"+ Add Book"</button>
                    <button
                        type="button"
                        class="btn btn-sm"
                        aria-label="Open command palette"
                        on:click=move |_| open_palette()
                    >
                        {format!("{} Commands", tauri_bridge::command_shortcut_label())}
                    </button>
                </form>

                // Row 2: Compact Library dropdown pill, Tags, Filters, More ▾, Book count & Grid/List toggle
                <div class="library-toolbar-row">
                    <div class="library-toolbar-controls">
                        // Merged Library Dropdown Pill (<lib-name> ▾)
                        <div class="library-popover-wrap">
                            <button
                                type="button"
                                class="btn btn-sm lib-pill-btn"
                                aria-haspopup="menu"
                                aria-expanded=move || lib_menu_open.get().to_string()
                                aria-label="Switch or manage active library"
                                disabled=library_switch_busy
                                on:click=move |_| {
                                    more_menu_open.set(false);
                                    lib_menu_open.update(|v| *v = !*v);
                                }
                            >
                                <span aria-hidden="true">"▤"</span>
                                <span class="lib-pill-name">
                                    {move || {
                                        libraries_active
                                            .get()
                                            .map(|a| a.name)
                                            .or_else(|| {
                                                state
                                                    .desktop_library_path
                                                    .get()
                                                    .and_then(|p| p.rsplit('/').next().filter(|s| !s.is_empty()).map(str::to_string))
                                            })
                                            .unwrap_or_else(|| "Library".to_string())
                                    }}
                                </span>
                                <span aria-hidden="true">"▾"</span>
                            </button>
                            <Show when=move || lib_menu_open.get()>
                                <div class="library-popover-menu" role="menu" aria-label="Library switcher menu">
                                    <div class="library-popover-section">"Libraries"</div>
                                    <Show
                                        when=move || !libraries_list.get().is_empty()
                                        fallback=move || view! {
                                            <div class="subtle" style="padding:6px 10px;font-size:0.8rem;">"Active library loaded"</div>
                                        }
                                    >
                                        <For
                                            each=move || libraries_list.get()
                                            key=|l| l.path.clone()
                                            children=move |lib| {
                                                let lib_path = lib.path.clone();
                                                let lib_path_check = lib.path.clone();
                                                let label = if lib.exists {
                                                    lib.name.clone()
                                                } else {
                                                    format!("{} (missing)", lib.name)
                                                };
                                                view! {
                                                    <button
                                                        type="button"
                                                        class="catalog-menu-item"
                                                        role="menuitem"
                                                        on:click=move |_| {
                                                            lib_menu_open.set(false);
                                                            if libraries_active.get_untracked().map(|a| a.path) != Some(lib_path.clone()) {
                                                                do_switch_library(lib_path.clone(), false);
                                                            }
                                                        }
                                                    >
                                                        <span class="truncate">{label}</span>
                                                        <Show when=move || libraries_active.get().map(|a| a.path).as_deref() == Some(lib_path_check.as_str())>
                                                            <span aria-hidden="true">"✓"</span>
                                                        </Show>
                                                    </button>
                                                }
                                            }
                                        />
                                    </Show>
                                    <div class="library-popover-divider" role="separator"></div>
                                    <button
                                        type="button"
                                        class="catalog-menu-item"
                                        role="menuitem"
                                        on:click=move |_| {
                                            lib_menu_open.set(false);
                                            library_switch_error.set(None);
                                            library_modal_open.set(true);
                                        }
                                    >"⇄ Switch / Create Library…"</button>
                                    <Show when=move || state.is_desktop_runtime.get()>
                                        <button
                                            type="button"
                                            class="catalog-menu-item"
                                            role="menuitem"
                                            on:click=move |_| {
                                                lib_menu_open.set(false);
                                                pick_library_folder_native(true);
                                            }
                                        >"📂 Open Library Folder…"</button>
                                    </Show>
                                </div>
                            </Show>
                        </div>

                        <button
                            type="button"
                            class=move || if tag_sidebar_open.get() { "btn btn-primary btn-sm" } else { "btn btn-sm" }
                            aria-expanded=move || tag_sidebar_open.get().to_string()
                            on:click=move |_| {
                                tag_sidebar_user_toggled.set(true);
                                tag_sidebar_open.update(|v| *v = !*v);
                            }
                        >"⊞ Tags"</button>

                        <Show when=move || state.is_wide_or_ultrawide()>
                            <button
                                type="button"
                                class=move || if inspector_docked.get() { "btn btn-primary btn-sm" } else { "btn btn-sm" }
                                aria-pressed=move || inspector_docked.get().to_string()
                                title="Toggle docked right book inspector"
                                on:click=move |_| {
                                    let next = !inspector_docked.get_untracked();
                                    inspector_docked.set(next);
                                    crate::state::save_storage(
                                        KEY_LIBRARY_INSPECTOR_DOCKED,
                                        if next { "true" } else { "false" },
                                    );
                                    if !next {
                                        selected.set(None);
                                    }
                                }
                            >"◫ Inspector"</button>
                        </Show>

                        <button
                            type="button"
                            class=move || if filters_open.get() { "btn btn-primary btn-sm" } else { "btn btn-sm" }
                            aria-expanded=move || filters_open.get().to_string()
                            on:click=move |_| filters_open.update(|v| *v = !*v)
                        >
                            {move || if filters_open.get() { "▴ Filters" } else { "▾ Filters" }}
                        </button>

                        // Overflow More ▾ menu (secondary tools + Catalog exports + Formats guide)
                        <div class="library-popover-wrap">
                            <button
                                type="button"
                                class="btn btn-sm"
                                aria-haspopup="menu"
                                aria-expanded=move || more_menu_open.get().to_string()
                                on:click=move |_| {
                                    lib_menu_open.set(false);
                                    more_menu_open.update(|v| *v = !*v);
                                }
                            >"More ▾"</button>
                            <Show when=move || more_menu_open.get()>
                                <div class="library-popover-menu" role="menu" aria-label="More library tools">
                                    <div class="library-popover-section">"Library Tools"</div>
                                    <button
                                        type="button"
                                        class="catalog-menu-item"
                                        role="menuitem"
                                        disabled=move || selected_ids.get().is_empty()
                                        on:click=move |_| {
                                            more_menu_open.set(false);
                                            open_bulk_modal();
                                        }
                                    >
                                        {move || {
                                            let n = selected_ids.get().len();
                                            if n > 0 {
                                                format!("✎ Bulk Edit ({n})")
                                            } else {
                                                "✎ Bulk Edit (select books)".to_string()
                                            }
                                        }}
                                    </button>
                                    <button
                                        type="button"
                                        class="catalog-menu-item"
                                        role="menuitem"
                                        on:click=move |ev| {
                                            more_menu_open.set(false);
                                            on_random_book(ev);
                                        }
                                    >"🎲 Random Book"</button>
                                    <button
                                        type="button"
                                        class="catalog-menu-item"
                                        role="menuitem"
                                        on:click=move |ev| {
                                            more_menu_open.set(false);
                                            on_open_annotations(ev);
                                        }
                                    >"✎ Highlights & Notes"</button>
                                    <button
                                        type="button"
                                        class="catalog-menu-item"
                                        role="menuitem"
                                        on:click=move |_| {
                                            more_menu_open.set(false);
                                            open_notes_modal("authors".to_string(), String::new());
                                        }
                                    >"📝 Category Notes"</button>
                                    <button
                                        type="button"
                                        class="catalog-menu-item"
                                        role="menuitem"
                                        on:click=move |ev| {
                                            more_menu_open.set(false);
                                            on_check_library(ev);
                                        }
                                    >"✓ Check Library"</button>
                                    <button
                                        type="button"
                                        class="catalog-menu-item"
                                        role="menuitem"
                                        on:click=move |_| {
                                            more_menu_open.set(false);
                                            open_trash_drawer();
                                        }
                                    >"🗑 Trash / Recycle Bin"</button>

                                    <div class="library-popover-divider" role="separator"></div>
                                    <div class="library-popover-section">"Export Catalog"</div>
                                    {["csv", "bibtex", "xml", "epub"].into_iter().map(|fmt| {
                                        let href = state.client().catalog_url(fmt);
                                        let ext = if fmt == "bibtex" { "bib" } else { fmt };
                                        let filename = format!("genesis-catalog.{ext}");
                                        let label = match fmt {
                                            "csv" => "↓ CSV Spreadsheet",
                                            "bibtex" => "↓ BibTeX Citations",
                                            "xml" => "↓ XML Backup",
                                            _ => "↓ EPUB Catalog Book",
                                        };
                                        if tauri_bridge::is_tauri_runtime() {
                                            view! {
                                                <button
                                                    type="button"
                                                    class="catalog-menu-item"
                                                    role="menuitem"
                                                    on:click=move |_| {
                                                        more_menu_open.set(false);
                                                        catalog_menu_open.set(false);
                                                        trigger_native_save(href.clone(), filename.clone());
                                                    }
                                                >{label}</button>
                                            }.into_any()
                                        } else {
                                            view! {
                                                <a
                                                    class="catalog-menu-item"
                                                    role="menuitem"
                                                    href=href
                                                    target="_blank"
                                                    rel="noopener"
                                                    on:click=move |_| {
                                                        more_menu_open.set(false);
                                                        catalog_menu_open.set(false);
                                                    }
                                                >{label}</a>
                                            }.into_any()
                                        }
                                    }).collect_view()}

                                    <div class="library-popover-divider" role="separator"></div>
                                    <button
                                        type="button"
                                        class="catalog-menu-item"
                                        role="menuitem"
                                        aria-expanded=move || formats_guide_open.get().to_string()
                                        on:click=move |_| formats_guide_open.update(|v| *v = !*v)
                                    >
                                        <span>"ℹ Formats guide"</span>
                                        <span aria-hidden="true">{move || if formats_guide_open.get() { "▴" } else { "▾" }}</span>
                                    </button>
                                    <Show when=move || formats_guide_open.get()>
                                        <div class="formats-guide-box" role="note">
                                            <div><strong>"EPUB"</strong>": Standard reflowable e-book."</div>
                                            <div><strong>"M4B"</strong>": Chaptered audiobook format."</div>
                                            <div><strong>"AZW3"</strong>": Kindle KF8 format (convertible to EPUB)."</div>
                                            <div><strong>"OPDS"</strong>": Catalog feed for e-reader apps."</div>
                                            <div><strong>"Whispersync"</strong>": Synced text + narrated audio."</div>
                                        </div>
                                    </Show>
                                </div>
                            </Show>
                        </div>
                    </div>

                    <div class="library-toolbar-controls">
                        <Show when=move || !list_mode.get()>
                            <div class="cover-size-control" role="group" aria-label="Cover card size">
                                <label for="cover-size-slider" class="sr-only">"Cover card size in pixels"</label>
                                {COVER_SIZE_PRESETS.iter().copied().map(|(label, px)| view! {
                                    <button
                                        type="button"
                                        class=move || if cover_size_px.get() == px { "chip active cover-size-preset" } else { "chip cover-size-preset" }
                                        aria-label=format!("Set cover size to {label} ({px} pixels)")
                                        aria-pressed=move || (cover_size_px.get() == px).to_string()
                                        on:click=move |_| apply_cover_size(px)
                                    >{label}</button>
                                }).collect_view()}
                                <input
                                    id="cover-size-slider"
                                    class="cover-size-slider"
                                    type="range"
                                    min=COVER_SIZE_MIN_PX.to_string()
                                    max=COVER_SIZE_MAX_PX.to_string()
                                    step="5"
                                    aria-label="Cover size slider"
                                    prop:value=move || cover_size_px.get().to_string()
                                    on:input=move |ev| {
                                        if let Ok(raw) = event_target_value(&ev).parse::<i32>() {
                                            apply_cover_size(clamp_cover_size_px(raw));
                                        }
                                    }
                                />
                                <span class="subtle mono cover-size-readout" aria-hidden="true">
                                    {move || format!("{}px", cover_size_px.get())}
                                </span>
                            </div>
                        </Show>
                        <span class="subtle" style="font-size:0.84rem;">
                            {move || format!("{} book{}", total.get(), if total.get() == 1 { "" } else { "s" })}
                        </span>
                        <button
                            type="button"
                            class="btn btn-sm"
                            aria-label="Toggle grid or list layout"
                            on:click=move |_| list_mode.update(|v| *v = !*v)
                        >
                            {move || if list_mode.get() { "⊞ Grid" } else { "☰ List" }}
                        </button>
                    </div>
                </div>

                // Collapsible Quick-filter chips + Saved Searches bar (toggled via Filters button)
                <Show when=move || filters_open.get()>
                    <div class="row-between library-filters-drawer" style="flex-wrap:wrap;gap:8px;">
                        <div class="chip-row" style="align-items:center;">
                            <For
                                each=move || { QUICK_CHIPS.iter().copied().collect::<Vec<_>>() }
                                key=|item| item.1
                                children=move |(label, token)| {
                                    let is_active = move || {
                                        query.get().split_whitespace().any(|t| t.eq_ignore_ascii_case(token))
                                    };
                                    view! {
                                        <button
                                            type="button"
                                            class=move || if is_active() { "chip active" } else { "chip" }
                                            on:click=move |_| on_chip_click(token)
                                        >
                                            {label}
                                        </button>
                                    }
                                }
                            />
                            <For
                                each=move || saved_searches.get()
                                key=|s| s.name.clone()
                                children=move |s| {
                                    let q_run = s.query.clone();
                                    let n_del = s.name.clone();
                                    view! {
                                        <span class="saved-search-chip">
                                            <button
                                                type="button"
                                                class="chip"
                                                on:click=move |_| {
                                                    query.set(q_run.clone());
                                                    fetch_books(q_run.clone());
                                                }
                                            >{format!("🔖 {}", s.name)}</button>
                                            <button
                                                type="button"
                                                class="chip-x"
                                                aria-label=format!("Delete saved search {}", s.name)
                                                on:click=move |_| {
                                                    let client = state.client();
                                                    let del_name = n_del.clone();
                                                    spawn_local(async move {
                                                        if client.delete_saved_search(&del_name).await.is_ok() {
                                                            fetch_saved_searches();
                                                        }
                                                    });
                                                }
                                            >"×"</button>
                                        </span>
                                    }
                                }
                            />
                        </div>
                        <div class="row" style="gap:4px;align-items:center;">
                            <input
                                class="input input-sm"
                                style="width:145px;"
                                type="text"
                                aria-label="Saved search name"
                                placeholder="Save filter name…"
                                prop:value=save_search_name
                                on:input=move |ev| save_search_name.set(event_target_value(&ev))
                            />
                            <button type="button" class="btn btn-sm" on:click=on_save_search>"+ Save"</button>
                            <HelpTip term="Saved Search" />
                        </div>
                    </div>
                </Show>
                <Show when=move || !selected_ids.get().is_empty()>
                    <div class="row-between card" style="padding:8px 12px;margin-top:6px;flex-wrap:wrap;gap:8px;background:var(--bg-elev);">
                        <span class="badge badge-accent">
                            {move || format!("{} selected", selected_ids.get().len())}
                        </span>
                        <div class="row" style="gap:6px;flex-wrap:wrap;">
                            <button
                                type="button"
                                class="btn btn-sm"
                                on:click=move |_| {
                                    let all_ids: BTreeSet<i64> = visible_books.get_untracked().iter().map(|b| b.id).collect();
                                    selected_ids.set(all_ids);
                                }
                            >"Select All Visible"</button>
                            <button
                                type="button"
                                class="btn btn-primary btn-sm"
                                on:click=move |_| open_bulk_modal()
                            >"Bulk Edit Selected"</button>
                            <button
                                type="button"
                                class="btn btn-ghost btn-sm"
                                on:click=move |_| selected_ids.set(BTreeSet::new())
                            >"Clear Selection"</button>
                        </div>
                    </div>
                </Show>
            </div>

            <ErrorBanner message=error_msg.into() />

            <CategoryTabsBar
                categories=mihon_categories.into()
                selected_category=active_category_id
                total_books=Signal::derive(move || books.get().len())
                on_manage=Callback::new(move |_| {
                    fetch_categories();
                    cat_manager_open.set(true);
                })
                loading=cat_filter_loading.into()
            />

            <div class="virtual-shelves-bar" role="tablist" aria-label="Virtual shelves">
                {VirtualShelfKind::BUILTINS
                    .iter()
                    .cloned()
                    .map(|kind| {
                        let kind_click = kind.clone();
                        let kind_cls = kind.clone();
                        let kind_sel = kind.clone();
                        let label = kind.label();
                        view! {
                            <button
                                type="button"
                                role="tab"
                                aria-selected=move || {
                                    if active_shelf.get() == kind_sel { "true" } else { "false" }
                                }
                                class=move || {
                                    if active_shelf.get() == kind_cls {
                                        "virtual-shelf-pill active"
                                    } else {
                                        "virtual-shelf-pill"
                                    }
                                }
                                on:click=move |_| {
                                    let was_custom = matches!(
                                        active_shelf.get_untracked(),
                                        VirtualShelfKind::Custom(_)
                                    );
                                    active_shelf.set(kind_click.clone());
                                    if was_custom {
                                        query.set(String::new());
                                        fetch_books(String::new());
                                    }
                                }
                            >
                                {label}
                            </button>
                        }
                    })
                    .collect_view()}
                <For
                    each=move || custom_shelves.get()
                    key=|s| s.id.clone()
                    children=move |shelf| {
                        let id_sel = shelf.id.clone();
                        let id_cls = shelf.id.clone();
                        let id_click = shelf.id.clone();
                        let id_del = shelf.id.clone();
                        let q_click = shelf.query.clone();
                        let label = shelf.label.clone();
                        let del_aria = format!("Remove shelf {}", shelf.label);
                        view! {
                            <span class=move || {
                                if active_shelf.get() == VirtualShelfKind::Custom(id_cls.clone()) {
                                    "virtual-shelf-pill custom active"
                                } else {
                                    "virtual-shelf-pill custom"
                                }
                            }>
                                <button
                                    type="button"
                                    role="tab"
                                    class="virtual-shelf-label-btn"
                                    title=format!("Query: {q_click}")
                                    aria-selected=move || {
                                        if active_shelf.get() == VirtualShelfKind::Custom(id_sel.clone()) {
                                            "true"
                                        } else {
                                            "false"
                                        }
                                    }
                                    on:click=move |_| {
                                        active_shelf.set(VirtualShelfKind::Custom(id_click.clone()));
                                        query.set(q_click.clone());
                                        fetch_books(q_click.clone());
                                    }
                                >
                                    {label}
                                </button>
                                <button
                                    type="button"
                                    class="virtual-shelf-remove"
                                    aria-label=del_aria
                                    title="Remove pinned shelf"
                                    on:click=move |ev| {
                                        ev.stop_propagation();
                                        let mut updated = Vec::new();
                                        custom_shelves.update(|list| {
                                            list.retain(|item| item.id != id_del);
                                            updated = list.clone();
                                        });
                                        save_custom_shelves(&updated);
                                        if active_shelf.get_untracked()
                                            == VirtualShelfKind::Custom(id_del.clone())
                                        {
                                            active_shelf.set(VirtualShelfKind::AllBooks);
                                        }
                                    }
                                >"×"</button>
                            </span>
                        }
                    }
                />
                <Show
                    when=move || pin_shelf_open.get()
                    fallback=move || view! {
                        <button
                            type="button"
                            class="virtual-shelf-pill virtual-shelf-pin-btn"
                            title="Pin the current search query as a custom shelf"
                            on:click=move |_| {
                                let q = query.get_untracked();
                                if q.trim().is_empty() {
                                    state.push_toast(
                                        "Enter a search query first to pin a shelf",
                                        ToastKind::Info,
                                    );
                                    return;
                                }
                                pin_shelf_label.set(String::new());
                                pin_shelf_open.set(true);
                            }
                        >"+ Pin Current Search"</button>
                    }
                >
                    <form
                        class="virtual-shelf-pin-form"
                        on:submit=move |ev| {
                            ev.prevent_default();
                            let q = query.get_untracked().trim().to_string();
                            let lbl = pin_shelf_label.get_untracked().trim().to_string();
                            if q.is_empty() || lbl.is_empty() {
                                return;
                            }
                            let id = format!("shelf-{}", js_sys::Date::now() as u64);
                            let entry = CustomVirtualShelf {
                                id: id.clone(),
                                label: lbl,
                                query: q,
                            };
                            let mut updated = Vec::new();
                            custom_shelves.update(|list| {
                                list.push(entry);
                                updated = list.clone();
                            });
                            save_custom_shelves(&updated);
                            active_shelf.set(VirtualShelfKind::Custom(id));
                            pin_shelf_open.set(false);
                            pin_shelf_label.set(String::new());
                        }
                    >
                        <input
                            type="text"
                            class="input input-sm virtual-shelf-pin-input"
                            aria-label="Custom shelf name"
                            placeholder="Shelf name…"
                            prop:value=pin_shelf_label
                            on:input=move |ev| pin_shelf_label.set(event_target_value(&ev))
                        />
                        <button type="submit" class="btn btn-primary btn-sm">"Pin"</button>
                        <button
                            type="button"
                            class="btn btn-ghost btn-sm"
                            aria-label="Cancel pinning shelf"
                            on:click=move |_| pin_shelf_open.set(false)
                        >"×"</button>
                    </form>
                </Show>
            </div>

            <div class=move || match (tag_sidebar_open.get(), use_docked_inspector()) {
                (true, true) => "library-layout with-sidebar with-inspector",
                (true, false) => "library-layout with-sidebar",
                (false, true) => "library-layout with-inspector",
                (false, false) => "library-layout",
            }>
                // Collapsible 9-category Tag Browser Sidebar
                <Show when=move || tag_sidebar_open.get()>
                    <aside class="tag-browser-sidebar card" aria-label="Tag Browser">
                        <div class="row-between" style="margin-bottom:8px;">
                            <strong class="heading-with-tip">"Tag Browser" <HelpTip term="Tag Browser" /></strong>
                            <button
                                type="button"
                                class="btn btn-ghost btn-sm"
                                aria-label="Close Tag Browser"
                                on:click=move |_| {
                                    tag_sidebar_user_toggled.set(true);
                                    tag_sidebar_open.set(false);
                                }
                            >"×"</button>
                        </div>
                        <Show
                            when=move || !tag_categories.get().is_empty()
                            fallback=move || view! { <p class="subtle" style="margin:0;">"No categories loaded yet."</p> }
                        >
                            <div class="stack" style="gap:8px;">
                                <For
                                    each=move || tag_categories.get()
                                    key=|c| c.id.clone()
                                    children=move |cat| {
                                        let item_count = cat.items.len();
                                        let items = cat.items.clone();
                                        view! {
                                            <details open={item_count > 0 && (cat.id == "tags" || cat.id == "authors" || cat.id == "formats")}>
                                                <summary class="tag-cat-summary">
                                                    <span>{cat.label}</span>
                                                    <span class="badge badge-info">{item_count}</span>
                                                </summary>
                                                <div class="tag-cat-items">
                                                    {let cat_id_for_note = cat.id.clone();
                                                    items.into_iter().take(40).map(|item| {
                                                        let sq = item.search_query.clone();
                                                        let val = item.value.clone();
                                                        let val_for_note = item.value.clone();
                                                        let cat_note = cat_id_for_note.clone();
                                                        let note_aria = format!("Edit note for {cat_note} {val_for_note}");
                                                        let cnt = item.count;
                                                        view! {
                                                            <div class="row" style="gap:2px;align-items:center;">
                                                                <button
                                                                    type="button"
                                                                    class="tag-cat-btn"
                                                                    style="flex:1;min-width:0;"
                                                                    on:click=move |_| {
                                                                        query.set(sq.clone());
                                                                        fetch_books(sq.clone());
                                                                    }
                                                                >
                                                                    <span class="truncate">{val}</span>
                                                                    <span class="subtle">{cnt}</span>
                                                                </button>
                                                                <button
                                                                    type="button"
                                                                    class="btn btn-ghost btn-sm"
                                                                    style="padding:2px 5px;font-size:0.72rem;"
                                                                    aria-label=note_aria
                                                                    title="Category note"
                                                                    on:click=move |_| open_notes_modal(cat_note.clone(), val_for_note.clone())
                                                                >"📝"</button>
                                                            </div>
                                                        }
                                                    }).collect_view()}
                                                </div>
                                            </details>
                                        }
                                    }
                                />
                            </div>
                        </Show>
                    </aside>
                </Show>

                <div class="library-main">
                    <Show when=move || !continue_reading_items.get().is_empty()>
                        <section class="continue-reading-strip" aria-label="Continue Reading">
                            <div class="continue-reading-header">
                                <h3 class="continue-reading-title">"Continue Reading"</h3>
                                {move || {
                                    let stats = state.reading_stats.get();
                                    let today_lbl = format_today_reading_mins(stats.today_seconds);
                                    let pill_text = if stats.streak_days > 0 {
                                        format!("Today: {today_lbl} · 🔥 {}-day streak", stats.streak_days)
                                    } else {
                                        format!("Today: {today_lbl}")
                                    };
                                    view! {
                                        <span class="reading-stats-pill" title="Daily reading session stats">
                                            {pill_text}
                                        </span>
                                    }
                                }}
                            </div>
                            <div class="continue-reading-row">
                                <For
                                    each=move || continue_reading_items.get()
                                    key=|(b, r)| (b.id, r.updated_at_ms)
                                    children=move |(book, rec)| {
                                        let bid = book.id;
                                        let has_cover = book.has_cover;
                                        let title = book.title.clone();
                                        let author = book.primary_author();
                                        let cloth_cls = book_cloth_palette(&title, &author);
                                        let cover_src = move || {
                                            state.api_url(&format!("/api/books/{bid}/cover"))
                                        };
                                        let alt_text = format_book_cover_alt(&book);
                                        let pct = if rec.finished {
                                            100.0
                                        } else {
                                            rec.percent.clamp(0.0, 100.0)
                                        };
                                        let pct_title = format!("{pct:.0}% read");
                                        let width_style = if pct > 0.0 {
                                            format!("width:{pct:.1}%;min-width:6px;")
                                        } else {
                                            "width:0%;".to_string()
                                        };
                                        let ch_label = if rec.chapter_title.trim().is_empty() {
                                            format!("Chapter {}", rec.chapter_index + 1)
                                        } else {
                                            rec.chapter_title.clone()
                                        };
                                        let eta_label = rec.eta_label.clone();
                                        let read_href = format!("/read/{bid}");
                                        let read_href_card = read_href.clone();
                                        let read_href_key = read_href.clone();
                                        let continue_aria = format!("Resume reading {}", book.title);
                                        view! {
                                            <article
                                                class="continue-reading-card"
                                                role="link"
                                                tabindex="0"
                                                aria-label=continue_aria
                                                on:click=move |_| nav_to(read_href_card.clone())
                                                on:keydown=move |ev: KeyboardEvent| {
                                                    if ev.key() == "Enter" || ev.key() == " " {
                                                        ev.prevent_default();
                                                        nav_to(read_href_key.clone());
                                                    }
                                                }
                                            >
                                                <div class="continue-reading-thumb">
                                                    <Show
                                                        when=move || has_cover
                                                        fallback=move || view! {
                                                            <div class=format!("cover-cloth continue-cloth {cloth_cls}") aria-hidden="true">
                                                                <span class="continue-cloth-initial">
                                                                    {title.chars().next().unwrap_or('✦').to_string()}
                                                                </span>
                                                            </div>
                                                        }
                                                    >
                                                        <img src=cover_src alt=alt_text.clone() loading="lazy" />
                                                    </Show>
                                                </div>
                                                <div class="continue-reading-body">
                                                    <div class="continue-reading-book-title truncate" title=book.title.clone()>
                                                        {book.title.clone()}
                                                    </div>
                                                    <div class="continue-reading-chapter subtle truncate" title=ch_label.clone()>
                                                        {ch_label.clone()}
                                                    </div>
                                                    <div class="card-progress-bar continue-progress-bar continue-reading-progress" title=pct_title>
                                                        <div class="card-progress-fill" style=width_style></div>
                                                    </div>
                                                    <div class="continue-reading-foot">
                                                        <span class="subtle continue-eta">
                                                            {if !eta_label.trim().is_empty() {
                                                                eta_label
                                                            } else if rec.finished {
                                                                "Finished".to_string()
                                                            } else {
                                                                format!("{pct:.0}%")
                                                            }}
                                                        </span>
                                                        <A
                                                            href=read_href
                                                            attr:class="btn btn-primary btn-sm continue-resume-btn"
                                                            on:click=|ev| ev.stop_propagation()
                                                        >
                                                            "Resume →"
                                                        </A>
                                                    </div>
                                                </div>
                                            </article>
                                        }
                                    }
                                />
                            </div>
                        </section>
                    </Show>
                    <Show
                        when=move || !loading.get()
                        fallback=move || view! { <div class="empty-state"><p>"Loading library…"</p></div> }
                    >
                        <Show
                            when=move || !books.get().is_empty()
                            fallback=move || view! {
                                <Show
                                    when=move || query.get().trim().is_empty()
                                    fallback=move || view! {
                                        <EmptyState
                                            title="No matching books"
                                            description="Try clearing your search filters or broaden your Calibre query."
                                        >
                                            <button
                                                type="button"
                                                class="btn btn-primary btn-sm"
                                                on:click=move |_| {
                                                    query.set(String::new());
                                                    fetch_books(String::new());
                                                }
                                            >"Clear Search"</button>
                                        </EmptyState>
                                    }
                                >
                                    <section class="genesis-onboarding-card" aria-label="Empty library onboarding">
                                        <h2>"Welcome to your Genesis library"</h2>
                                        <p>
                                            "Import EPUB, PDF, or M4B audiobooks, drag and drop files directly onto this window, or open an existing Calibre library folder."
                                        </p>
                                        <div class="row" style="flex-wrap:wrap;justify-content:center;gap:8px;">
                                            <button
                                                type="button"
                                                class="btn btn-primary"
                                                on:click=move |_| import_books_native_or_modal()
                                            >"+ Import Books"</button>
                                            <button
                                                type="button"
                                                class="btn"
                                                disabled=library_switch_busy
                                                on:click=move |_| pick_library_folder_native(false)
                                            >"Open Library Folder…"</button>
                                            <Show when=move || state.is_desktop_runtime.get()>
                                                <button
                                                    type="button"
                                                    class="btn btn-ghost"
                                                    on:click=move |_| open_add_modal()
                                                >"Add Manually"</button>
                                            </Show>
                                        </div>
                                        <Show when=move || !state.discovered_calibre_libraries.get().is_empty()>
                                            <div class="genesis-onboarding-banner" role="region" aria-label="Discovered Calibre libraries">
                                                <div style="font-weight:700;font-size:0.9rem;">
                                                    "Found existing Python Calibre library on this computer"
                                                </div>
                                                <For
                                                    each=move || state.discovered_calibre_libraries.get()
                                                    key=|lib| lib.path.clone()
                                                    children=move |lib| {
                                                        let open_path = lib.path.clone();
                                                        let label = if lib.name.trim().is_empty() {
                                                            lib.path.clone()
                                                        } else {
                                                            lib.name.clone()
                                                        };
                                                        view! {
                                                            <div class="discovered-lib-item">
                                                                <div style="min-width:0;flex:1;">
                                                                    <div style="font-weight:600;">{label}</div>
                                                                    <div class="subtle" style="font-size:0.8rem;">
                                                                        {format!("{} book(s) · {}", lib.book_count, format_bytes(lib.total_bytes))}
                                                                    </div>
                                                                </div>
                                                                <button
                                                                    type="button"
                                                                    class="btn btn-primary btn-sm"
                                                                    disabled=library_switch_busy
                                                                    on:click=move |_| do_switch_library(open_path.clone(), false)
                                                                >"Open Library"</button>
                                                            </div>
                                                        }
                                                    }
                                                />
                                            </div>
                                        </Show>
                                    </section>
                                </Show>
                            }
                        >
                            <Show
                                when=move || !list_mode.get()
                                fallback=move || {
                                    view! {
                                    <div class="book-table-wrap">
                                        <table class="table">
                                            <thead>
                                                <tr>
                                                    <th style="width:32px;">
                                                        <input
                                                            type="checkbox"
                                                            aria-label="Select all visible books"
                                                            prop:checked=move || {
                                                                let list = visible_books.get();
                                                                !list.is_empty() && list.iter().all(|b| selected_ids.get().contains(&b.id))
                                                            }
                                                            on:change=move |ev| {
                                                                if event_target_checked(&ev) {
                                                                    let all_ids: BTreeSet<i64> = visible_books.get_untracked().iter().map(|b| b.id).collect();
                                                                    selected_ids.set(all_ids);
                                                                } else {
                                                                    selected_ids.set(BTreeSet::new());
                                                                }
                                                            }
                                                        />
                                                    </th>
                                                    {move || active_table_cols.get().into_iter().map(|cfg| {
                                                        let (sort_opt, label) = table_col_meta(&cfg.key);
                                                        let width_style = format!("min-width:{}px;", cfg.width);
                                                        if let Some(col) = sort_opt {
                                                            let aria_sort = move || {
                                                                if sort_col.get() == Some(col) {
                                                                    sort_dir.get().aria_sort()
                                                                } else {
                                                                    "none"
                                                                }
                                                            };
                                                            let indicator = move || {
                                                                if sort_col.get() == Some(col) {
                                                                    sort_dir.get().arrow()
                                                                } else {
                                                                    "↕"
                                                                }
                                                            };
                                                            let cls = move || {
                                                                if sort_col.get() == Some(col) {
                                                                    "sort-header-btn active"
                                                                } else {
                                                                    "sort-header-btn"
                                                                }
                                                            };
                                                            view! {
                                                                <th aria-sort=aria_sort style=width_style>
                                                                    <button
                                                                        type="button"
                                                                        class=cls
                                                                        aria-label=format!("Sort by {label}")
                                                                        on:click=move |_| toggle_sort_column(col)
                                                                    >
                                                                        <span>{label}</span>
                                                                        <span class="sort-indicator" aria-hidden="true">{indicator}</span>
                                                                    </button>
                                                                </th>
                                                            }.into_any()
                                                        } else {
                                                            view! {
                                                                <th style=width_style>{label}</th>
                                                            }.into_any()
                                                        }
                                                    }).collect_view()}
                                                    <th>"Actions"</th>
                                                </tr>
                                            </thead>
                                            <tbody>
                                                <For
                                                    each=move || { visible_books.get().into_iter().enumerate().collect::<Vec<_>>() }
                                                    key=|(_, b)| b.id
                                                    children=move |(idx, book)| {
                                                        let bid = book.id;
                                                        let b_title = book.title.clone();
                                                        let b_title_rate = book.title.clone();
                                                        let b_title_ser = book.title.clone();
                                                        let b_open = book.clone();
                                                        let b_ctx = book.clone();
                                                        let b_ai = book.clone();
                                                        let b_cp = book.clone();
                                                        let b_for_cells = book.clone();
                                                        let read_href = format!("/read/{}", book.id);
                                                        let studio_href = format!("/studio/{}", book.id);
                                                        let series_raw = book.series.clone().unwrap_or_default();
                                                        let series_idx_val = book.series_index;
                                                        let series_label = book.series.as_ref().map(|s| format!("{s} #{}", book.series_index)).unwrap_or_else(|| "—".to_string());
                                                        let fmts = book.formats.iter().map(|f| f.format.clone()).collect::<Vec<_>>().join(", ");
                                                        let modified_str = format_short_date(&book);
                                                        let pubdate_str = book.pubdate.clone().filter(|s| !s.trim().is_empty()).map(|s| if s.len() >= 10 { s[..10].to_string() } else { s }).unwrap_or_else(|| "—".to_string());
                                                        let publisher_str = book.publisher.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "—".to_string());
                                                        let tags_str = if book.tags.is_empty() { "—".to_string() } else { book.tags.join(", ") };
                                                        let primary_author = book.primary_author();
                                                        let has_gap = book_has_metadata_gap(&book);
                                                        let current_rating = book.rating.unwrap_or(0);
                                                        let book_for_row_rule = book.clone();
                                                        let row_tint = Memo::new(move |_| {
                                                            user_prefs
                                                                .get()
                                                                .and_then(|p| find_row_color_rule(&p.coloring_rules, &book_for_row_rule))
                                                        });
                                                        let row_cls = move || {
                                                            let mut c = "clickable-row".to_string();
                                                            if focused_idx.get() == Some(idx) {
                                                                c.push_str(" focused");
                                                            }
                                                            if selected_ids.get().contains(&bid) {
                                                                c.push_str(" is-selected");
                                                            }
                                                            if row_tint.get().is_some() {
                                                                c.push_str(" prefs-row-tinted");
                                                            }
                                                            c
                                                        };
                                                        let row_style = move || {
                                                            row_tint
                                                                .get()
                                                                .map(|(hex, _)| format!("--prefs-rule-color:{hex};"))
                                                                .unwrap_or_default()
                                                        };
                                                        let series_raw_for_edit = series_raw.clone();
                                                        view! {
                                                            <tr
                                                                class=row_cls
                                                                style=row_style
                                                                data-book-idx=idx.to_string()
                                                                on:click=move |ev| {
                                                                    focused_idx.set(Some(idx));
                                                                    if event_shift_key(ev.as_ref()) {
                                                                        ev.prevent_default();
                                                                        select_range_to(bid);
                                                                    } else if event_ctrl_or_meta(ev.as_ref()) {
                                                                        ev.prevent_default();
                                                                        toggle_book_selected(bid);
                                                                    } else {
                                                                        open_book(b_open.clone());
                                                                    }
                                                                }
                                                                on:dblclick=move |ev| {
                                                                    ev.stop_propagation();
                                                                    nav_to(format!("/read/{bid}"));
                                                                }
                                                                on:contextmenu=move |ev| {
                                                                    ev.prevent_default();
                                                                    ev.stop_propagation();
                                                                    open_context_menu(ev.as_ref(), idx, b_ctx.clone());
                                                                }
                                                            >
                                                                <td on:click=|ev| ev.stop_propagation()>
                                                                    <input
                                                                        type="checkbox"
                                                                        aria-label=format!("Select book {b_title}")
                                                                        prop:checked=move || selected_ids.get().contains(&bid)
                                                                        on:click=move |ev| {
                                                                            ev.stop_propagation();
                                                                            last_shift_checkbox.set_value(event_shift_key(ev.as_ref()));
                                                                        }
                                                                        on:change=move |_| {
                                                                            if last_shift_checkbox.get_value() {
                                                                                last_shift_checkbox.set_value(false);
                                                                                select_range_to(bid);
                                                                            } else {
                                                                                toggle_book_selected(bid);
                                                                            }
                                                                        }
                                                                    />
                                                                </td>
                                                                {move || {
                                                                    let cols = active_table_cols.get();
                                                                    let prefs_opt = user_prefs.get();
                                                                    let row_icon = row_tint.get().and_then(|(_, ico)| ico);
                                                                    cols.into_iter().enumerate().map(|(c_idx, cfg)| {
                                                                        let cell_tint = prefs_opt
                                                                            .as_ref()
                                                                            .and_then(|p| find_cell_color_rule(&p.coloring_rules, &b_for_cells, &cfg.key));
                                                                        let cell_cls = if cell_tint.is_some() {
                                                                            "prefs-cell-tinted"
                                                                        } else {
                                                                            ""
                                                                        };
                                                                        let cell_style = cell_tint
                                                                            .as_ref()
                                                                            .map(|(hex, _)| format!("--prefs-rule-color:{hex};"))
                                                                            .unwrap_or_default();
                                                                        let cell_icon = cell_tint
                                                                            .and_then(|(_, ico)| ico)
                                                                            .or_else(|| if c_idx == 0 { row_icon.clone() } else { None });
                                                                        let icon_view = cell_icon.map(|ico| view! {
                                                                            <span class="prefs-color-icon" aria-hidden="true">{ico}</span>
                                                                        });
                                                                        match cfg.key.as_str() {
                                                                            "title" => view! {
                                                                                <td class=cell_cls style=format!("font-weight:600;{cell_style}")>
                                                                                    {icon_view}
                                                                                    {b_title.clone()}
                                                                                    {move || {
                                                                                        state.reading_progress.with(|map| {
                                                                                            map.get(&bid).and_then(|rec| {
                                                                                                if rec.finished {
                                                                                                    Some(view! {
                                                                                                        <span class="badge badge-ok table-progress-pill" title="Finished">"✓"</span>
                                                                                                    }.into_any())
                                                                                                } else if rec.percent > 0.0 {
                                                                                                    let pct = rec.percent.clamp(0.0, 100.0);
                                                                                                    let lbl = format!("{pct:.0}%");
                                                                                                    let tip = format!("{pct:.0}% read");
                                                                                                    Some(view! {
                                                                                                        <span class="badge table-progress-pill" title=tip>{lbl}</span>
                                                                                                    }.into_any())
                                                                                                } else {
                                                                                                    None
                                                                                                }
                                                                                            })
                                                                                        })
                                                                                    }}
                                                                                    {has_gap.then(|| view! { <span class="badge badge-warn" style="margin-left:6px;">"Missing details"</span> })}
                                                                                </td>
                                                                            }.into_any(),
                                                                            "authors" => view! {
                                                                                <td class=format!("muted {cell_cls}") style=cell_style>
                                                                                    {icon_view}
                                                                                    {primary_author.clone()}
                                                                                </td>
                                                                            }.into_any(),
                                                                            "series" => {
                                                                                let s_lbl = series_label.clone();
                                                                                let s_raw = series_raw_for_edit.clone();
                                                                                let s_aria = format!("Edit series for {b_title_ser}");
                                                                                view! {
                                                                                    <td class=cell_cls style=cell_style on:click=|ev| ev.stop_propagation()>
                                                                                        <Show
                                                                                            when=move || editing_series_id.get() == Some(bid)
                                                                                            fallback={
                                                                                                let s_lbl = s_lbl.clone();
                                                                                                let s_raw = s_raw.clone();
                                                                                                let s_aria = s_aria.clone();
                                                                                                move || {
                                                                                                    let s_raw_btn = s_raw.clone();
                                                                                                    view! {
                                                                                                        <button
                                                                                                            type="button"
                                                                                                            class="inline-series-trigger"
                                                                                                            aria-label=s_aria.clone()
                                                                                                            title="Click to quick-edit series"
                                                                                                            on:click=move |_| {
                                                                                                                editing_series_name.set(s_raw_btn.clone());
                                                                                                                editing_series_index.set(if s_raw_btn.is_empty() {
                                                                                                                    "1".to_string()
                                                                                                                } else {
                                                                                                                    format!("{series_idx_val}")
                                                                                                                });
                                                                                                                editing_series_id.set(Some(bid));
                                                                                                            }
                                                                                                        >
                                                                                                            {s_lbl.clone()}
                                                                                                        </button>
                                                                                                    }
                                                                                                }
                                                                                            }
                                                                                        >
                                                                                            <div class="inline-series-edit">
                                                                                                <input
                                                                                                    type="text"
                                                                                                    class="input input-sm"
                                                                                                    aria-label="Series name"
                                                                                                    placeholder="Series"
                                                                                                    prop:value=editing_series_name
                                                                                                    on:input=move |ev| editing_series_name.set(event_target_value(&ev))
                                                                                                    on:keydown=move |ev: KeyboardEvent| {
                                                                                                        ev.stop_propagation();
                                                                                                        if ev.key() == "Enter" {
                                                                                                            ev.prevent_default();
                                                                                                            quick_update_series(bid, editing_series_name.get_untracked(), editing_series_index.get_untracked());
                                                                                                        } else if ev.key() == "Escape" {
                                                                                                            ev.prevent_default();
                                                                                                            editing_series_id.set(None);
                                                                                                        }
                                                                                                    }
                                                                                                />
                                                                                                <input
                                                                                                    type="number"
                                                                                                    step="0.5"
                                                                                                    class="input input-sm inline-series-idx"
                                                                                                    aria-label="Series index"
                                                                                                    placeholder="#"
                                                                                                    prop:value=editing_series_index
                                                                                                    on:input=move |ev| editing_series_index.set(event_target_value(&ev))
                                                                                                    on:keydown=move |ev: KeyboardEvent| {
                                                                                                        ev.stop_propagation();
                                                                                                        if ev.key() == "Enter" {
                                                                                                            ev.prevent_default();
                                                                                                            quick_update_series(bid, editing_series_name.get_untracked(), editing_series_index.get_untracked());
                                                                                                        } else if ev.key() == "Escape" {
                                                                                                            ev.prevent_default();
                                                                                                            editing_series_id.set(None);
                                                                                                        }
                                                                                                    }
                                                                                                />
                                                                                                <button
                                                                                                    type="button"
                                                                                                    class="btn btn-primary btn-sm"
                                                                                                    aria-label="Save series"
                                                                                                    disabled=move || saving_inline_id.get() == Some(bid)
                                                                                                    on:click=move |_| quick_update_series(bid, editing_series_name.get_untracked(), editing_series_index.get_untracked())
                                                                                                >"✓"</button>
                                                                                                <button
                                                                                                    type="button"
                                                                                                    class="btn btn-ghost btn-sm"
                                                                                                    aria-label="Cancel series edit"
                                                                                                    on:click=move |_| editing_series_id.set(None)
                                                                                                >"×"</button>
                                                                                            </div>
                                                                                        </Show>
                                                                                    </td>
                                                                                }.into_any()
                                                                            }
                                                                            "rating" => {
                                                                                let b_tr = b_title_rate.clone();
                                                                                view! {
                                                                                    <td class=cell_cls style=cell_style on:click=|ev| ev.stop_propagation()>
                                                                                        <div class="inline-star-group" role="group" aria-label=format!("Rate {b_tr}")>
                                                                                            {(1i64..=5).map(|star| {
                                                                                                let val = star * 2;
                                                                                                let filled = current_rating >= val;
                                                                                                let next_val = if current_rating == val { None } else { Some(val) };
                                                                                                view! {
                                                                                                    <button
                                                                                                        type="button"
                                                                                                        class=if filled { "inline-star-btn filled" } else { "inline-star-btn" }
                                                                                                        aria-label=format!("Rate {b_tr} {star} of 5 stars")
                                                                                                        aria-pressed=filled.to_string()
                                                                                                        disabled=move || saving_inline_id.get() == Some(bid)
                                                                                                        on:click=move |_| quick_update_rating(bid, next_val)
                                                                                                    >{if filled { "★" } else { "☆" }}</button>
                                                                                                }
                                                                                            }).collect_view()}
                                                                                        </div>
                                                                                    </td>
                                                                                }.into_any()
                                                                            }
                                                                            "tags" => view! {
                                                                                <td class=cell_cls style=cell_style>
                                                                                    {icon_view}
                                                                                    <span class="subtle" style="font-size:0.8rem;">{tags_str.clone()}</span>
                                                                                </td>
                                                                            }.into_any(),
                                                                            "formats" => view! {
                                                                                <td class=cell_cls style=cell_style>
                                                                                    {icon_view}
                                                                                    <span class="mono subtle">{fmts.clone()}</span>
                                                                                </td>
                                                                            }.into_any(),
                                                                            "publisher" => view! {
                                                                                <td class=cell_cls style=cell_style>
                                                                                    {icon_view}
                                                                                    <span class="subtle" style="font-size:0.82rem;">{publisher_str.clone()}</span>
                                                                                </td>
                                                                            }.into_any(),
                                                                            "pubdate" => view! {
                                                                                <td class=cell_cls style=cell_style>
                                                                                    {icon_view}
                                                                                    <span class="mono subtle" style="font-size:0.78rem;">{pubdate_str.clone()}</span>
                                                                                </td>
                                                                            }.into_any(),
                                                                            "timestamp" => view! {
                                                                                <td class=cell_cls style=cell_style>
                                                                                    {icon_view}
                                                                                    <span class="mono subtle" style="font-size:0.78rem;">{modified_str.clone()}</span>
                                                                                </td>
                                                                            }.into_any(),
                                                                            _ => view! { <td class=cell_cls style=cell_style>"—"</td> }.into_any(),
                                                                        }
                                                                    }).collect_view()
                                                                }}
                                                                <td on:click=|ev| ev.stop_propagation()>
                                                                    <div class="row">
                                                                        <A href=read_href attr:class="btn btn-sm">"Read"</A>
                                                                        <A href=studio_href attr:class="btn btn-sm">"Studio"</A>
                                                                        <button type="button" class="btn btn-sm" on:click=move |_| open_convert_polish(b_cp.clone(), "convert")>"↻ Convert"</button>
                                                                        <button type="button" class="btn btn-sm" on:click=move |_| open_ai_drawer(b_ai.clone(), "research")>"✨ AI"</button>
                                                                    </div>
                                                                </td>
                                                            </tr>
                                                        }
                                                    }
                                                />
                                            </tbody>
                                        </table>
                                    </div>
                                    }
                                }
                            >
                                <div
                                    class=move || {
                                        if selected_ids.get().is_empty() {
                                            "book-grid"
                                        } else {
                                            "book-grid has-selection"
                                        }
                                    }
                                    style=move || format!("--book-card-min: {}px;", cover_size_px.get())
                                >
                                    <For
                                        each=move || { visible_books.get().into_iter().enumerate().collect::<Vec<_>>() }
                                        key=|(_, b)| b.id
                                        children=move |(idx, book)| {
                                            let b_open = book.clone();
                                            let b_details = book.clone();
                                            let b_ctx = book.clone();
                                            let b_enrich = book.clone();
                                            let bid_cover = book.id;
                                            let cover_src = move || {
                                                state.api_url(&format!("/api/books/{bid_cover}/cover"))
                                            };
                                            let first_fmt = book.formats.first().map(|f| f.format.clone());
                                            let has_cover = book.has_cover;
                                            let has_gap = book_has_metadata_gap(&book);
                                            let title = book.title.clone();
                                            let title_alt = format_book_cover_alt(&book);
                                            let title_alt_fb = title_alt.clone();
                                            let title_card = book.title.clone();
                                            let title_for_aria = book.title.clone();
                                            let details_title = format!("Details for {}", book.title);
                                            let inspect_aria = move || {
                                                if state.is_touch_layout() {
                                                    if selected_ids.get().is_empty() {
                                                        format!("Read {title_for_aria}")
                                                    } else {
                                                        format!("Select {title_for_aria}")
                                                    }
                                                } else {
                                                    format!("Inspect {title_for_aria}")
                                                }
                                            };
                                            let hit_title = move || {
                                                if state.is_touch_layout() {
                                                    if selected_ids.get().is_empty() {
                                                        "Tap to read · Use ⋯ for details"
                                                    } else {
                                                        "Tap to toggle selection"
                                                    }
                                                } else {
                                                    "Click for details · Double-click or Enter to read · Right-click for actions"
                                                }
                                            };
                                            let bid = book.id;
                                            let read_href = format!("/read/{bid}");
                                            let read_cta_aria = format!("Read {}", book.title);
                                            let author = book.primary_author();
                                            let cloth_cls = book_cloth_palette(&title, &author);
                                            let rating = book.rating;
                                            let read_cta_label = move || {
                                                state.reading_progress.with(|map| {
                                                    if map
                                                        .get(&bid)
                                                        .is_some_and(|rec| rec.percent > 0.0 && !rec.finished)
                                                    {
                                                        "▶ Resume"
                                                    } else {
                                                        "📖 Read"
                                                    }
                                                })
                                            };
                                            let card_cls = move || {
                                                if focused_idx.get() == Some(idx) {
                                                    "book-card focused"
                                                } else {
                                                    "book-card"
                                                }
                                            };
                                            let wrap_cls = move || {
                                                if selected_ids.get().contains(&bid) {
                                                    "book-card-wrap is-selected"
                                                } else {
                                                    "book-card-wrap"
                                                }
                                            };
                                            let select_label = format!("Select {}", book.title);
                                            view! {
                                                <div
                                                    class=wrap_cls
                                                    data-book-idx=idx.to_string()
                                                    on:contextmenu=move |ev| {
                                                        ev.prevent_default();
                                                        ev.stop_propagation();
                                                        open_context_menu(ev.as_ref(), idx, b_ctx.clone());
                                                    }
                                                >
                                                    <input
                                                        type="checkbox"
                                                        class="book-select-checkbox"
                                                        aria-label=select_label
                                                        prop:checked=move || selected_ids.get().contains(&bid)
                                                        on:click=move |ev| {
                                                            ev.stop_propagation();
                                                            last_shift_checkbox.set_value(event_shift_key(ev.as_ref()));
                                                        }
                                                        on:change=move |_| {
                                                            if last_shift_checkbox.get_value() {
                                                                last_shift_checkbox.set_value(false);
                                                                select_range_to(bid);
                                                            } else {
                                                                toggle_book_selected(bid);
                                                            }
                                                        }
                                                    />
                                                    <div class=card_cls>
                                                        <button
                                                            type="button"
                                                            class="book-card-hit"
                                                            aria-label=inspect_aria
                                                            title=hit_title
                                                            on:click=move |ev| {
                                                                let _ = focused_idx.try_set(Some(idx));
                                                                if event_shift_key(ev.as_ref()) {
                                                                    ev.prevent_default();
                                                                    select_range_to(bid);
                                                                } else if event_ctrl_or_meta(ev.as_ref()) {
                                                                    ev.prevent_default();
                                                                    toggle_book_selected(bid);
                                                                } else if state
                                                                    .device_class
                                                                    .try_get_untracked()
                                                                    .is_some_and(|d| d.is_touch_layout())
                                                                {
                                                                    if selected_ids
                                                                        .try_get_untracked()
                                                                        .is_some_and(|s| !s.is_empty())
                                                                    {
                                                                        ev.prevent_default();
                                                                        toggle_book_selected(bid);
                                                                    } else {
                                                                        state.record_last_opened_book(bid);
                                                                        nav_to(format!("/read/{bid}"));
                                                                    }
                                                                } else {
                                                                    open_book(b_open.clone());
                                                                }
                                                            }
                                                            on:dblclick=move |ev| {
                                                                ev.stop_propagation();
                                                                nav_to(format!("/read/{bid}"));
                                                            }
                                                            on:keydown=move |ev: KeyboardEvent| {
                                                                if ev.key() == "Enter" {
                                                                    ev.prevent_default();
                                                                    ev.stop_propagation();
                                                                    nav_to(format!("/read/{bid}"));
                                                                }
                                                            }
                                                        />
                                                        <div class="cover-wrap">
                                                            <Show
                                                                when=move || has_cover
                                                                fallback=move || view! {
                                                                    <div class=format!("cover-fallback cover-cloth {cloth_cls}") role="img" aria-label=title_alt_fb.clone()>
                                                                        <div class="cover-cloth-inner">
                                                                            <span class="cover-cloth-ornament" aria-hidden="true">"✦"</span>
                                                                            <span class="cover-cloth-title">{title.clone()}</span>
                                                                            <span class="cover-cloth-rule" aria-hidden="true"></span>
                                                                            <span class="cover-cloth-author">{author.clone()}</span>
                                                                        </div>
                                                                    </div>
                                                                }
                                                            >
                                                                <img class="cover-img" src=cover_src alt=title_alt.clone() loading="lazy" />
                                                            </Show>
                                                            {first_fmt.map(|f| view! { <span class="cover-fmt-badge">{f}</span> })}
                                                            <A
                                                                href=read_href
                                                                attr:class="card-read-cta btn btn-primary btn-sm"
                                                                attr:aria-label=read_cta_aria
                                                                on:click=|ev| ev.stop_propagation()
                                                            >{read_cta_label}</A>
                                                            {move || {
                                                                state.reading_progress.with(|map| {
                                                                    map.get(&bid).and_then(|rec| {
                                                                        if rec.percent > 0.0 || rec.finished {
                                                                            let pct = if rec.finished {
                                                                                100.0
                                                                            } else {
                                                                                rec.percent.clamp(0.0, 100.0)
                                                                            };
                                                                            let tip = format!("{pct:.0}% read");
                                                                            let width_style = if pct > 0.0 {
                                                                                format!("width:{pct:.1}%;min-width:6px;")
                                                                            } else {
                                                                                "width:0%;".to_string()
                                                                            };
                                                                            Some(view! {
                                                                                <div class="card-progress-bar cover-edge-progress" title=tip>
                                                                                    <div class="card-progress-fill" style=width_style></div>
                                                                                </div>
                                                                            })
                                                                        } else {
                                                                            None
                                                                        }
                                                                    })
                                                                })
                                                            }}
                                                        </div>
                                                        <div class="book-card-body">
                                                            <div class="book-title">{title_card}</div>
                                                            <div class="book-author">{book.primary_author()}</div>
                                                            {book.series.clone().map(|s_name| {
                                                                let s_click = s_name.clone();
                                                                let s_idx = book.series_index;
                                                                view! {
                                                                    <button
                                                                        type="button"
                                                                        class="mihon-series-pill-btn card-series-pill"
                                                                        title="Open Series Hub"
                                                                        on:click=move |ev| {
                                                                            ev.prevent_default();
                                                                            ev.stop_propagation();
                                                                            series_hub_name.set(Some(s_click.clone()));
                                                                        }
                                                                    >
                                                                        {format!("{s_name} #{s_idx}")}
                                                                    </button>
                                                                }
                                                            })}
                                                            <Show when=move || rating.is_some()>
                                                                <StarRating rating=rating />
                                                            </Show>
                                                        </div>
                                                    </div>
                                                    <button
                                                        type="button"
                                                        class="card-details-btn"
                                                        aria-label="Book details"
                                                        title=details_title
                                                        on:click=move |ev| {
                                                            ev.stop_propagation();
                                                            let _ = focused_idx.try_set(Some(idx));
                                                            open_book(b_details.clone());
                                                        }
                                                    >"⋯"</button>
                                                    {has_gap.then(|| view! {
                                                        <button
                                                            type="button"
                                                            class="card-enrich-chip"
                                                            aria-label="Enrich missing details or generate cover"
                                                            title="Enrich missing details or generate cover"
                                                            on:click=move |ev| {
                                                                ev.stop_propagation();
                                                                open_ai_drawer(b_enrich.clone(), "research");
                                                            }
                                                        >"✨"</button>
                                                    })}
                                                </div>
                                            }
                                        }
                                    />
                                </div>
                            </Show>
                        </Show>
                    </Show>
                </div>

                // Docked Right Book Details & Quick-Actions Inspector (Wide / Ultrawide >= 1680px)
                <Show when=use_docked_inspector>
                    <aside id="book-detail-inspector" class="library-inspector-docked" aria-label="Selected book details">
                        {move || {
                            if let Some(book) = selected.get() {
                                render_book_detail_inner(book, true).into_any()
                            } else {
                                view! {
                                    <div class="library-inspector-empty">
                                        <p class="muted" style="margin:0;">
                                            "Select a book to inspect metadata, formats & quick actions."
                                        </p>
                                        <Show when=move || !books.get().is_empty()>
                                            <button
                                                type="button"
                                                class="btn btn-primary btn-sm"
                                                on:click=move |_| {
                                                    if let Some(first) = visible_books
                                                        .get_untracked()
                                                        .first()
                                                        .cloned()
                                                        .or_else(|| books.get_untracked().first().cloned())
                                                    {
                                                        open_book(first);
                                                    }
                                                }
                                            >"Inspect First Book"</button>
                                        </Show>
                                    </div>
                                }.into_any()
                            }
                        }}
                    </aside>
                </Show>
            </div>

            // Slide-over Book Detail Drawer (Standard/Compact or when docked inspector is turned off)
            <Show when=move || !use_docked_inspector() && selected.get().is_some()>
                {move || {
                    let Some(book) = selected.get() else {
                        return view! { <div /> }.into_any();
                    };
                    view! {
                        <div class="drawer-backdrop" on:click=move |_| selected.set(None)>
                            <aside id="book-detail-drawer" class="drawer" role="dialog" aria-modal="true" aria-label="Book details" on:click=|ev| ev.stop_propagation()>
                                {render_book_detail_inner(book, false)}
                            </aside>
                        </div>
                    }.into_any()
                }}
            </Show>

            // Accessible "AI Research & Cover Studio" Drawer (closes on Escape)
            <Show when=move || ai_book.get().is_some()>
                {move || {
                    let Some(book) = ai_book.get() else {
                        return view! { <div /> }.into_any();
                    };
                    let bid = book.id;
                    view! {
                        <div class="drawer-backdrop" on:click=move |_| ai_book.set(None)>
                            <aside
                                id="ai-studio-drawer"
                                class="drawer drawer-wide"
                                role="dialog"
                                aria-modal="true"
                                aria-labelledby="ai-studio-drawer-title"
                                on:click=|ev| ev.stop_propagation()
                            >
                                <div class="drawer-header">
                                    <div>
                                        <h2 id="ai-studio-drawer-title" style="margin:0;font-family:var(--font-serif);font-size:1.3rem;">
                                            {format!("AI Research & Cover — {}", book.title)}
                                        </h2>
                                        <div class="subtle">{book.primary_author()}</div>
                                    </div>
                                    <button type="button" class="btn btn-ghost btn-sm" aria-label="Close AI Research and Cover dialog" on:click=move |_| ai_book.set(None)>"×"</button>
                                </div>

                                <div class="drawer-body stack">
                                    <div class="chip-row" role="tablist" aria-label="AI studio tabs">
                                        <button
                                            type="button"
                                            role="tab"
                                            class=move || if ai_tab.get() == "research" { "chip active" } else { "chip" }
                                            aria-selected=move || (ai_tab.get() == "research").to_string()
                                            on:click=move |_| ai_tab.set("research".to_string())
                                        >"1. AI Book Research"</button>
                                        <button
                                            type="button"
                                            role="tab"
                                            class=move || if ai_tab.get() == "cover" { "chip active" } else { "chip" }
                                            aria-selected=move || (ai_tab.get() == "cover").to_string()
                                            on:click=move |_| ai_tab.set("cover".to_string())
                                        >"2. AI Cover Studio"</button>
                                    </div>

                                    <Show when=move || ai_error.get().is_some()>
                                        <div class="banner banner-error" role="alert">
                                            {move || ai_error.get().unwrap_or_default()}
                                        </div>
                                    </Show>

                                    // Tab 1: AI Book Research
                                    <Show when=move || ai_tab.get() == "research">
                                        <div class="stack">
                                            <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                                                <button type="button" class="btn btn-primary btn-sm" disabled=researching on:click=on_run_research>
                                                    {move || if researching.get() { "Researching with Local AI…" } else { "✨ Research Details with Local AI" }}
                                                </button>
                                                <span class="subtle">"Uses local Qwen4 + book excerpt (no cloud upload)."</span>
                                            </div>

                                            <Show when=move || research_resp.get().is_some()>
                                                {move || {
                                                    let Some(r) = research_resp.get() else {
                                                        return view! { <div /> }.into_any();
                                                    };
                                                    let chars = r.research.key_characters.clone();
                                                    let lit_ctx = r.research.literary_context.clone();
                                                    let diffs = r.diff.clone();
                                                    let conf_map = r.research.confidence.clone();
                                                    view! {
                                                        <div class="stack">
                                                            <div class="card" style="padding:10px;background:var(--bg-elev);">
                                                                <div class="row-between">
                                                                    <strong>"Proposed Changes (Current vs Proposed)"</strong>
                                                                    <span class="badge badge-info">{r.research.model_used.clone()}</span>
                                                                </div>
                                                                <div class="stack" style="gap:6px;margin-top:8px;">
                                                                    {diffs.into_iter().map(|d| {
                                                                        let fname = d.field.clone();
                                                                        let fname_get = fname.clone();
                                                                        let fname_set = fname.clone();
                                                                        let label = diff_field_label(&fname);
                                                                        let cur = format_json_preview(&d.current);
                                                                        let prop_val = format_json_preview(&d.proposed);
                                                                        let conf_pct = conf_map.get(&fname).map(|c| format!("{:.0}%", (c * 100.0).clamp(0.0, 100.0)));
                                                                        let chk_id = format!("res-chk-{fname}");
                                                                        let chk_id_for = chk_id.clone();
                                                                        view! {
                                                                            <div class="diff-row">
                                                                                <label for=chk_id_for class="row" style="gap:8px;align-items:flex-start;cursor:pointer;">
                                                                                    <input
                                                                                        id=chk_id
                                                                                        type="checkbox"
                                                                                        prop:checked=move || get_selection_field(&research_sel.get(), &fname_get)
                                                                                        on:change=move |ev| {
                                                                                            let checked = event_target_checked(&ev);
                                                                                            research_sel.update(|s| set_selection_field(s, &fname_set, checked));
                                                                                        }
                                                                                    />
                                                                                    <div style="flex:1;min-width:0;">
                                                                                        <div class="row" style="gap:6px;flex-wrap:wrap;">
                                                                                            <strong>{label}</strong>
                                                                                            {conf_pct.map(|p| view! { <span class="badge badge-ok">{format!("{p} confidence")}</span> })}
                                                                                            {d.would_fill.then(|| view! { <span class="badge badge-accent">"Fills gap"</span> })}
                                                                                        </div>
                                                                                        <div class="subtle" style="font-size:0.78rem;">{format!("Current: {cur}")}</div>
                                                                                        <div style="font-size:0.84rem;">{format!("Proposed: {prop_val}")}</div>
                                                                                    </div>
                                                                                </label>
                                                                            </div>
                                                                        }
                                                                    }).collect_view()}
                                                                </div>
                                                            </div>

                                                            {(!chars.is_empty()).then(|| view! {
                                                                <div class="card" style="padding:10px;">
                                                                    <strong>"Key Characters (Spoiler-Free)"</strong>
                                                                    <ul style="margin:6px 0 0;padding-left:18px;font-size:0.84rem;">
                                                                        {chars.into_iter().map(|c| view! {
                                                                            <li><strong>{c.name}</strong>{format!(" ({}) — {}", c.role, c.brief_description)}</li>
                                                                        }).collect_view()}
                                                                    </ul>
                                                                </div>
                                                            })}

                                                            {lit_ctx.filter(|s| !s.trim().is_empty()).map(|ctx| view! {
                                                                <div class="card" style="padding:10px;font-size:0.86rem;">
                                                                    <strong>"Literary Context"</strong>
                                                                    <p style="margin:4px 0 0;">{ctx}</p>
                                                                </div>
                                                            })}

                                                            <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                                                                <label class="row" style="gap:6px;cursor:pointer;">
                                                                    <input
                                                                        type="checkbox"
                                                                        prop:checked=move || research_sel.get().polish_epub
                                                                        on:change=move |ev| {
                                                                            let c = event_target_checked(&ev);
                                                                            research_sel.update(|s| s.polish_epub = c);
                                                                        }
                                                                    />
                                                                    <span>"Also polish embedded EPUB metadata"</span>
                                                                </label>
                                                                <button type="button" class="btn btn-primary btn-sm" disabled=applying_research on:click=on_apply_research>
                                                                    {move || if applying_research.get() { "Applying…" } else { "Apply Selected + Polish EPUB" }}
                                                                </button>
                                                            </div>
                                                        </div>
                                                    }.into_any()
                                                }}
                                            </Show>
                                        </div>
                                    </Show>

                                    // Tab 2: AI Cover Studio
                                    <Show when=move || ai_tab.get() == "cover">
                                        <div class="stack">
                                            <div class="field">
                                                <label for="cover-prompt-input">"Editable Visual Prompt"</label>
                                                <textarea
                                                    id="cover-prompt-input"
                                                    class="textarea"
                                                    rows="3"
                                                    prop:value=cover_prompt
                                                    on:input=move |ev| cover_prompt.set(event_target_value(&ev))
                                                />
                                            </div>

                                            <div class="field">
                                                <span style="font-size:0.84rem;font-weight:600;">"Art Style Preset"</span>
                                                <div class="chip-row" role="group" aria-label="Cover art style presets">
                                                    {CoverStylePreset::ALL.iter().copied().map(|preset| view! {
                                                        <button
                                                            type="button"
                                                            class=move || if cover_style.get() == preset { "chip active" } else { "chip" }
                                                            aria-pressed=move || (cover_style.get() == preset).to_string()
                                                            on:click=move |_| cover_style.set(preset)
                                                        >{preset.display_name()}</button>
                                                    }).collect_view()}
                                                </div>
                                            </div>

                                            <div class="field">
                                                <label for="cover-backend-select" class="sr-label-inline">
                                                    "Cover Backend"
                                                    <HelpTip term="Local Diffusion" />
                                                    <HelpTip term="SVG Cover Art" />
                                                </label>
                                                <select
                                                    id="cover-backend-select"
                                                    class="select"
                                                    prop:value=move || cover_backend.get().as_str().to_string()
                                                    on:change=move |ev| {
                                                        if let Ok(b) = event_target_value(&ev).parse::<CoverGenBackendChoice>() {
                                                            cover_backend.set(b);
                                                        }
                                                    }
                                                >
                                                    <option value="auto">"Auto (Best Available Local Backend)"</option>
                                                    <option value="local_diffusion">"Local Diffusion (FLUX / Z-Image)"</option>
                                                    <option value="llm_svg">"Qwen4 SVG Art (Vector)"</option>
                                                    <option value="procedural">"Editorial (Instant Procedural)"</option>
                                                </select>
                                            </div>

                                            <button type="button" class="btn btn-primary btn-sm" disabled=cover_generating on:click=on_generate_covers>
                                                {move || if cover_generating.get() { "Generating Cover Options…" } else { "🎨 Generate Cover Options" }}
                                            </button>

                                            <Show when=move || !cover_candidates.get().is_empty()>
                                                <div class="cover-candidates-grid">
                                                    <For
                                                        each=move || cover_candidates.get()
                                                        key=|c| c.candidate_id.clone()
                                                        children=move |cand| {
                                                            let cid = cand.candidate_id.clone();
                                                            let cid_apply = cand.candidate_id.clone();
                                                            let alt = cand.alt_text.clone();
                                                            let alt_apply = cand.alt_text.clone();
                                                            let preview_src = state.client().url(&cand.preview_url);
                                                            view! {
                                                                <figure class="cover-candidate-card">
                                                                    <img class="cover-candidate-img" src=preview_src alt=alt.clone() />
                                                                    <figcaption class="subtle" style="font-size:0.78rem;line-height:1.35;">
                                                                        {alt}
                                                                    </figcaption>
                                                                    <button
                                                                        type="button"
                                                                        class="btn btn-primary btn-sm"
                                                                        disabled=move || cover_applying.get().as_deref() == Some(cid.as_str())
                                                                        on:click=move |_| {
                                                                            let client = state.client();
                                                                            let c_id = cid_apply.clone();
                                                                            let c_alt = alt_apply.clone();
                                                                            cover_applying.set(Some(c_id.clone()));
                                                                            spawn_local(async move {
                                                                                let req = CoverApplyRequestDto {
                                                                                    candidate_id: Some(c_id),
                                                                                    alt_text: Some(c_alt),
                                                                                    polish_epub: Some(true),
                                                                                    ..Default::default()
                                                                                };
                                                                                match client.apply_book_cover(bid, &req).await {
                                                                                    Ok(applied) => {
                                                                                        books.update(|list| {
                                                                                            if let Some(slot) = list.iter_mut().find(|b| b.id == applied.book.id) {
                                                                                                *slot = applied.book.clone();
                                                                                            }
                                                                                        });
                                                                                        state.push_toast("Book cover updated!", ToastKind::Ok);
                                                                                        announcer.announce_polite("New cover applied and embedded into EPUB.");
                                                                                    }
                                                                                    Err(e) => ai_error.set(Some(format!("Cover apply failed: {e}"))),
                                                                                }
                                                                                cover_applying.set(None);
                                                                            });
                                                                        }
                                                                    >"Set as Book Cover"</button>
                                                                </figure>
                                                            }
                                                        }
                                                    />
                                                </div>
                                            </Show>
                                        </div>
                                    </Show>
                                </div>
                            </aside>
                        </div>
                    }.into_any()
                }}
            </Show>

            // Check Library Modal
            <Show when=move || health_modal_open.get()>
                <div class="modal-backdrop" on:click=move |_| health_modal_open.set(false)>
                    <section id="check-library-modal" class="modal-card" role="dialog" aria-modal="true" aria-labelledby="check-lib-title" on:click=|ev| ev.stop_propagation()>
                        <div class="panel-header">
                            <h2 id="check-lib-title" class="panel-title">"Library Health Check"</h2>
                            <button type="button" class="btn btn-ghost btn-sm" aria-label="Close library check dialog" on:click=move |_| health_modal_open.set(false)>"×"</button>
                        </div>
                        <Show
                            when=move || !health_loading.get()
                            fallback=move || view! { <p class="muted">"Scanning database and book folders…"</p> }
                        >
                            {move || health_report.get().map(|r| view! {
                                <div class="stack">
                                    <div class="row" style="gap:8px;flex-wrap:wrap;">
                                        <span class=if r.ok { "badge badge-ok" } else { "badge badge-warn" }>
                                            {if r.ok { "Healthy" } else { "Issues Found" }}
                                        </span>
                                        <span class="subtle">{format!("{} books scanned", r.total_books)}</span>
                                    </div>
                                    <div class="meta-grid">
                                        <span class="meta-key">"Missing Formats"</span><span>{r.missing_formats.len()}</span>
                                        <span class="meta-key">"Extra Unindexed Files"</span><span>{r.extra_files.len()}</span>
                                        <span class="meta-key">"Orphan Folders"</span><span>{r.orphan_folders.len()}</span>
                                    </div>
                                </div>
                            })}
                        </Show>
                    </section>
                </div>
            </Show>

            // Global Highlights & Notes Modal
            <Show when=move || annotations_modal_open.get()>
                <div class="modal-backdrop" on:click=move |_| annotations_modal_open.set(false)>
                    <section id="global-annotations-modal" class="modal-card shortcuts-modal" role="dialog" aria-modal="true" aria-labelledby="global-ann-title" on:click=|ev| ev.stop_propagation()>
                        <div class="panel-header">
                            <h2 id="global-ann-title" class="panel-title">"Global Highlights & Notes"</h2>
                            <button type="button" class="btn btn-ghost btn-sm" aria-label="Close highlights modal" on:click=move |_| annotations_modal_open.set(false)>"×"</button>
                        </div>
                        <Show
                            when=move || !annotations_loading.get()
                            fallback=move || view! { <p class="muted">"Loading highlights across library…"</p> }
                        >
                            <Show
                                when=move || !global_annotations.get().is_empty()
                                fallback=move || view! { <p class="subtle">"No highlights or notes saved yet."</p> }
                            >
                                <div class="stack" style="max-height:55vh;overflow-y:auto;">
                                    <For
                                        each=move || global_annotations.get()
                                        key=|a| a.id
                                        children=move |ann| view! {
                                            <div class="card" style="padding:10px;background:var(--bg-elev);">
                                                <div class="row-between">
                                                    <strong>{ann.book_title}</strong>
                                                    <span class="badge badge-accent">{ann.kind}</span>
                                                </div>
                                                {(!ann.quote.is_empty()).then(|| view! {
                                                    <blockquote style="margin:6px 0;padding-left:8px;border-left:2px solid var(--accent);font-family:var(--font-serif);">
                                                        {ann.quote}
                                                    </blockquote>
                                                })}
                                                {(!ann.note.is_empty()).then(|| view! {
                                                    <p class="subtle" style="margin:0;">{ann.note}</p>
                                                })}
                                            </div>
                                        }
                                    />
                                </div>
                            </Show>
                        </Show>
                    </section>
                </div>
            </Show>

            // Edit Book (EPUB / Check Book) Modal
            <Show when=move || editor_book.get().is_some()>
                {move || {
                    let Some(book) = editor_book.get() else {
                        return view! { <div /> }.into_any();
                    };
                    let bid = book.id;
                    view! {
                        <div class="modal-backdrop" on:click=move |_| editor_book.set(None)>
                            <section id="epub-editor-modal" class="modal-card shortcuts-modal" role="dialog" aria-modal="true" aria-labelledby="epub-editor-title" on:click=|ev| ev.stop_propagation()>
                                <div class="panel-header">
                                    <h2 id="epub-editor-title" class="panel-title heading-with-tip">
                                        {format!("EPUB Editor — {}", book.title)}
                                        <HelpTip term="EPUB Editor" />
                                    </h2>
                                    <button type="button" class="btn btn-ghost btn-sm" aria-label="Close EPUB editor" on:click=move |_| editor_book.set(None)>"×"</button>
                                </div>
                                <div class="editor-grid">
                                    <div class="editor-file-list">
                                        <For
                                            each=move || editor_files.get()
                                            key=|f| f.path.clone()
                                            children=move |entry| {
                                                let p = entry.path.clone();
                                                let p_load = entry.path.clone();
                                                view! {
                                                    <button
                                                        type="button"
                                                        class=move || if editor_active_path.get() == p { "tag-cat-btn active" } else { "tag-cat-btn" }
                                                        on:click=move |_| {
                                                            let client = state.client();
                                                            let path = p_load.clone();
                                                            editor_busy.set(true);
                                                            spawn_local(async move {
                                                                match client.editor_read_file(bid, &path).await {
                                                                    Ok(f) => {
                                                                        let first_path = f.path.clone();
                                                                        let first_content = f.content.clone();
                                                                        editor_active_path.set(f.path);
                                                                        editor_content.set(f.content);
                                                                        if editor_savepoints.get_untracked().is_empty() {
                                                                            let id = editor_sp_next_id.get_untracked();
                                                                            editor_sp_next_id.set(id + 1);
                                                                            editor_savepoints.set(vec![(id, "Initial".to_string(), first_path, first_content)]);
                                                                            editor_sp_cursor.set(0);
                                                                        }
                                                                    }
                                                                    Err(e) => state.push_toast(format!("Read error: {e}"), ToastKind::Error),
                                                                }
                                                                editor_busy.set(false);
                                                            });
                                                        }
                                                    >
                                                        <span class="mono truncate" style="font-size:0.76rem;">{entry.path}</span>
                                                    </button>
                                                }
                                            }
                                        />
                                    </div>
                                    <div class="stack" style="min-width:0;">
                                        <label for="epub-editor-textarea" class="subtle mono" style="font-size:0.78rem;">
                                            {move || {
                                                let p = editor_active_path.get();
                                                if p.is_empty() { "Select a file on the left to inspect or edit".to_string() } else { p }
                                            }}
                                        </label>
                                        <textarea
                                            id="epub-editor-textarea"
                                            class="textarea mono"
                                            rows="12"
                                            prop:value=editor_content
                                            on:input=move |ev| editor_content.set(event_target_value(&ev))
                                        />
                                        <div class="row" style="gap:6px;flex-wrap:wrap;align-items:center;" role="toolbar" aria-label="EPUB editor savepoints and undo/redo">
                                            <label for="epub-savepoint-label" class="sr-only">"Savepoint label"</label>
                                            <input
                                                id="epub-savepoint-label"
                                                type="text"
                                                class="input"
                                                style="max-width:160px;padding:4px 8px;font-size:0.78rem;"
                                                aria-label="Savepoint label"
                                                placeholder="Checkpoint label…"
                                                prop:value=editor_sp_label
                                                on:input=move |ev| editor_sp_label.set(event_target_value(&ev))
                                            />
                                            <button
                                                type="button"
                                                class="btn btn-sm"
                                                disabled=move || editor_active_path.get().is_empty()
                                                on:click=move |_| {
                                                    let path = editor_active_path.get_untracked();
                                                    let content = editor_content.get_untracked();
                                                    let raw_label = editor_sp_label.get_untracked();
                                                    let label = if raw_label.trim().is_empty() {
                                                        format!("Checkpoint {}", editor_sp_next_id.get_untracked())
                                                    } else {
                                                        raw_label.trim().to_string()
                                                    };
                                                    let mut list = editor_savepoints.get_untracked();
                                                    let cur = editor_sp_cursor.get_untracked();
                                                    if !list.is_empty() && cur + 1 < list.len() {
                                                        list.truncate(cur + 1);
                                                    }
                                                    let id = editor_sp_next_id.get_untracked();
                                                    editor_sp_next_id.set(id + 1);
                                                    list.push((id, label.clone(), path, content));
                                                    if list.len() > 50 {
                                                        list.remove(0);
                                                    }
                                                    let new_cursor = list.len() - 1;
                                                    editor_savepoints.set(list);
                                                    editor_sp_cursor.set(new_cursor);
                                                    editor_sp_label.set(String::new());
                                                    announcer.announce_polite(&format!("Created savepoint {label}"));
                                                }
                                            >"+ Savepoint"</button>
                                            <button
                                                type="button"
                                                class="btn btn-sm"
                                                aria-label="Undo to previous savepoint"
                                                disabled=move || editor_savepoints.get().is_empty() || editor_sp_cursor.get() == 0
                                                on:click=move |_| {
                                                    let list = editor_savepoints.get_untracked();
                                                    let cur = editor_sp_cursor.get_untracked();
                                                    if cur > 0 && let Some((_, lbl, p, c)) = list.get(cur - 1) {
                                                        editor_sp_cursor.set(cur - 1);
                                                        editor_active_path.set(p.clone());
                                                        editor_content.set(c.clone());
                                                        announcer.announce_polite(&format!("Undid to savepoint {lbl}"));
                                                    }
                                                }
                                            >"↶ Undo"</button>
                                            <button
                                                type="button"
                                                class="btn btn-sm"
                                                aria-label="Redo to next savepoint"
                                                disabled=move || {
                                                    let list = editor_savepoints.get();
                                                    list.is_empty() || editor_sp_cursor.get() + 1 >= list.len()
                                                }
                                                on:click=move |_| {
                                                    let list = editor_savepoints.get_untracked();
                                                    let cur = editor_sp_cursor.get_untracked();
                                                    if cur + 1 < list.len() && let Some((_, lbl, p, c)) = list.get(cur + 1) {
                                                        editor_sp_cursor.set(cur + 1);
                                                        editor_active_path.set(p.clone());
                                                        editor_content.set(c.clone());
                                                        announcer.announce_polite(&format!("Redid to savepoint {lbl}"));
                                                    }
                                                }
                                            >"↷ Redo"</button>
                                            <button
                                                type="button"
                                                class="btn btn-sm"
                                                aria-label="Rewind to initial savepoint"
                                                disabled=move || editor_savepoints.get().is_empty() || editor_sp_cursor.get() == 0
                                                on:click=move |_| {
                                                    let list = editor_savepoints.get_untracked();
                                                    if let Some((_, lbl, p, c)) = list.first() {
                                                        editor_sp_cursor.set(0);
                                                        editor_active_path.set(p.clone());
                                                        editor_content.set(c.clone());
                                                        announcer.announce_polite(&format!("Rewound to savepoint {lbl}"));
                                                    }
                                                }
                                            >"⏮ Rewind"</button>
                                            <span class="subtle" style="font-size:0.74rem;">
                                                {move || {
                                                    let len = editor_savepoints.get().len();
                                                    if len == 0 {
                                                        "0 savepoints".to_string()
                                                    } else {
                                                        format!("Savepoint {}/{len}", editor_sp_cursor.get() + 1)
                                                    }
                                                }}
                                            </span>
                                        </div>
                                        <div class="row" style="gap:8px;flex-wrap:wrap;">
                                            <button
                                                type="button"
                                                class="btn btn-primary btn-sm"
                                                disabled=move || editor_busy.get() || editor_active_path.get().is_empty()
                                                on:click=move |_| {
                                                    let client = state.client();
                                                    let req = EpubEditorSaveRequestDto {
                                                        path: editor_active_path.get_untracked(),
                                                        content: editor_content.get_untracked(),
                                                    };
                                                    editor_busy.set(true);
                                                    spawn_local(async move {
                                                        match client.editor_save_file(bid, &req).await {
                                                            Ok(_) => state.push_toast("Saved EPUB file", ToastKind::Ok),
                                                            Err(e) => state.push_toast(format!("Save failed: {e}"), ToastKind::Error),
                                                        }
                                                        editor_busy.set(false);
                                                    });
                                                }
                                            >"Save File"</button>
                                            <button
                                                type="button"
                                                class="btn btn-sm"
                                                disabled=editor_busy
                                                on:click=move |_| {
                                                    let client = state.client();
                                                    editor_busy.set(true);
                                                    spawn_local(async move {
                                                        match client.editor_check_book(bid).await {
                                                            Ok(res) => {
                                                                let cnt = res.issues.len();
                                                                editor_issues.set(res.issues);
                                                                state.push_toast(format!("Check Book found {cnt} issue(s)"), ToastKind::Info);
                                                            }
                                                            Err(e) => state.push_toast(format!("Check failed: {e}"), ToastKind::Error),
                                                        }
                                                        editor_busy.set(false);
                                                    });
                                                }
                                            >"✓ Check Book"</button>
                                        </div>
                                        <Show when=move || !editor_issues.get().is_empty()>
                                            <div class="stack" style="gap:4px;max-height:140px;overflow-y:auto;">
                                                <For
                                                    each={move || editor_issues.get().into_iter().enumerate().collect::<Vec<_>>()}
                                                    key=|(i, _)| *i
                                                    children=move |(_, iss)| view! {
                                                        <div class="subtle" style="font-size:0.78rem;">
                                                            <span class="badge badge-warn">{iss.severity}</span>
                                                            {format!(" {} — {}", iss.path, iss.message)}
                                                        </div>
                                                    }
                                                />
                                            </div>
                                        </Show>
                                    </div>
                                </div>
                            </section>
                        </div>
                    }.into_any()
                }}
            </Show>

            // Category Notes Modal (notes.db)
            <Show when=move || notes_modal_open.get()>
                <div class="modal-backdrop" on:click=move |_| notes_modal_open.set(false)>
                    <section
                        id="category-notes-modal"
                        class="modal-card shortcuts-modal"
                        style="max-width:740px;max-height:90vh;overflow-y:auto;"
                        role="dialog"
                        aria-modal="true"
                        aria-labelledby="category-notes-modal-title"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <div class="panel-header">
                            <h2 id="category-notes-modal-title" class="panel-title">"Category Notes (notes.db)"</h2>
                            <button type="button" class="btn btn-ghost btn-sm" aria-label="Close category notes dialog" on:click=move |_| notes_modal_open.set(false)>"×"</button>
                        </div>
                        <Show when=move || notes_error.get().is_some()>
                            <div class="banner banner-error" role="alert">
                                {move || notes_error.get().unwrap_or_default()}
                            </div>
                        </Show>
                        <div class="stack" style="gap:10px;">
                            <div class="row" style="gap:8px;flex-wrap:wrap;align-items:flex-end;">
                                <div class="stack" style="gap:4px;min-width:140px;">
                                    <label for="notes-category-select" class="subtle" style="font-size:0.78rem;">"Category"</label>
                                    <select
                                        id="notes-category-select"
                                        class="select"
                                        prop:value=notes_category
                                        on:change=move |ev| {
                                            let val = event_target_value(&ev);
                                            notes_category.set(val.clone());
                                            fetch_notes(val, notes_search.get_untracked());
                                        }
                                    >
                                        <option value="authors">"Authors"</option>
                                        <option value="tags">"Tags"</option>
                                        <option value="series">"Series"</option>
                                        <option value="publisher">"Publisher"</option>
                                        <option value="languages">"Languages"</option>
                                    </select>
                                </div>
                                <div class="stack" style="gap:4px;flex:1;min-width:180px;">
                                    <label for="notes-item-input" class="subtle" style="font-size:0.78rem;">"Item name"</label>
                                    <input
                                        id="notes-item-input"
                                        type="text"
                                        class="input"
                                        placeholder="e.g. Frank Herbert or Sci-Fi"
                                        prop:value=notes_item
                                        on:input=move |ev| notes_item.set(event_target_value(&ev))
                                    />
                                </div>
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    disabled=move || notes_busy.get() || notes_item.get().trim().is_empty()
                                    on:click=move |_| {
                                        let client = state.client();
                                        let cat = notes_category.get_untracked();
                                        let item = notes_item.get_untracked();
                                        notes_busy.set(true);
                                        notes_error.set(None);
                                        spawn_local(async move {
                                            match client.get_note(&cat, &item).await {
                                                Ok(n) => notes_doc.set(n.doc),
                                                Err(e) => notes_error.set(Some(e)),
                                            }
                                            notes_busy.set(false);
                                        });
                                    }
                                >"Load"</button>
                            </div>
                            <div class="stack" style="gap:4px;">
                                <label for="notes-doc-textarea" class="subtle" style="font-size:0.78rem;">"Note content (plain text, Markdown, or HTML)"</label>
                                <textarea
                                    id="notes-doc-textarea"
                                    class="textarea"
                                    rows="5"
                                    placeholder="Write biographical notes, reading reminders, or collection context…"
                                    prop:value=notes_doc
                                    on:input=move |ev| notes_doc.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="row" style="gap:8px;flex-wrap:wrap;">
                                <button
                                    type="button"
                                    class="btn btn-primary btn-sm"
                                    disabled=move || notes_busy.get() || notes_item.get().trim().is_empty()
                                    on:click=move |_| {
                                        let client = state.client();
                                        let cat = notes_category.get_untracked();
                                        let item = notes_item.get_untracked();
                                        let doc = notes_doc.get_untracked();
                                        notes_busy.set(true);
                                        notes_error.set(None);
                                        spawn_local(async move {
                                            match client.set_note(&cat, &item, &doc).await {
                                                Ok(_) => {
                                                    state.push_toast(format!("Saved note for {cat}:{item}"), ToastKind::Ok);
                                                    fetch_notes(cat, notes_search.get_untracked());
                                                }
                                                Err(e) => notes_error.set(Some(e)),
                                            }
                                            notes_busy.set(false);
                                        });
                                    }
                                >"Save Note"</button>
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    disabled=move || notes_busy.get() || notes_item.get().trim().is_empty()
                                    on:click=move |_| {
                                        let client = state.client();
                                        let cat = notes_category.get_untracked();
                                        let item = notes_item.get_untracked();
                                        notes_busy.set(true);
                                        notes_error.set(None);
                                        spawn_local(async move {
                                            match client.delete_note(&cat, &item).await {
                                                Ok(_) => {
                                                    notes_doc.set(String::new());
                                                    state.push_toast(format!("Deleted note for {cat}:{item}"), ToastKind::Info);
                                                    fetch_notes(cat, notes_search.get_untracked());
                                                }
                                                Err(e) => notes_error.set(Some(e)),
                                            }
                                            notes_busy.set(false);
                                        });
                                    }
                                >"Delete Note"</button>
                            </div>
                            <hr style="border:none;border-top:1px solid var(--border-subtle);" />
                            <div class="row" style="gap:8px;align-items:flex-end;">
                                <div class="stack" style="gap:4px;flex:1;">
                                    <label for="notes-search-input" class="subtle" style="font-size:0.78rem;">"Search saved notes"</label>
                                    <input
                                        id="notes-search-input"
                                        type="search"
                                        class="input"
                                        placeholder="Filter notes by keyword or item…"
                                        prop:value=notes_search
                                        on:input=move |ev| notes_search.set(event_target_value(&ev))
                                    />
                                </div>
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    on:click=move |_| fetch_notes(notes_category.get_untracked(), notes_search.get_untracked())
                                >"Search"</button>
                            </div>
                            <Show
                                when=move || !notes_list.get().is_empty()
                                fallback=move || view! { <p class="subtle" style="margin:0;">"No saved notes in this category yet."</p> }
                            >
                                <div class="stack" style="gap:6px;max-height:200px;overflow-y:auto;">
                                    <For
                                        each=move || notes_list.get()
                                        key=|n| n.id
                                        children=move |n| {
                                            let cat = n.category.clone();
                                            let item = n.item.clone();
                                            let doc = n.doc.clone();
                                            view! {
                                                <button
                                                    type="button"
                                                    class="tag-cat-btn"
                                                    style="text-align:left;padding:6px 8px;"
                                                    on:click=move |_| {
                                                        notes_category.set(cat.clone());
                                                        notes_item.set(item.clone());
                                                        notes_doc.set(doc.clone());
                                                    }
                                                >
                                                    <span class="stack" style="gap:2px;min-width:0;">
                                                        <strong>{format!("[{}] {}", n.category, n.item)}</strong>
                                                        <span class="subtle truncate" style="font-size:0.76rem;">{n.searchable_text}</span>
                                                    </span>
                                                </button>
                                            }
                                        }
                                    />
                                </div>
                            </Show>
                        </div>
                    </section>
                </div>
            </Show>

            // Multi-Library Switcher / Create Modal
            <Show when=move || library_modal_open.get()>
                <div class="modal-backdrop" on:click=move |_| library_modal_open.set(false)>
                    <section
                        id="library-switcher-modal"
                        class="modal-card shortcuts-modal"
                        style="max-width:560px;"
                        role="dialog"
                        aria-modal="true"
                        aria-labelledby="library-switcher-modal-title"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <div class="panel-header">
                            <h2 id="library-switcher-modal-title" class="panel-title">"Switch or Create Library"</h2>
                            <button type="button" class="btn btn-ghost btn-sm" aria-label="Close library switcher dialog" on:click=move |_| library_modal_open.set(false)>"×"</button>
                        </div>
                        <Show when=move || library_switch_error.get().is_some()>
                            <div class="banner banner-error" role="alert">
                                {move || library_switch_error.get().unwrap_or_default()}
                            </div>
                        </Show>
                        <form
                            class="stack"
                            style="gap:10px;"
                            on:submit=move |ev| {
                                ev.prevent_default();
                                let path = library_path_input.get_untracked();
                                let create = library_create_flag.get_untracked();
                                do_switch_library(path, create);
                            }
                        >
                            <div class="stack" style="gap:4px;">
                                <label for="library-path-input" class="subtle" style="font-size:0.78rem;">"Library directory path (absolute)"</label>
                                <div class="input-with-browse">
                                    <input
                                        id="library-path-input"
                                        type="text"
                                        class="input mono"
                                        placeholder="/path/to/Calibre Library"
                                        prop:value=library_path_input
                                        on:input=move |ev| library_path_input.set(event_target_value(&ev))
                                    />
                                    <Show when=move || state.is_desktop_runtime.get()>
                                        <button
                                            type="button"
                                            class="btn btn-sm"
                                            disabled=library_switch_busy
                                            on:click=move |_| pick_library_folder_native(true)
                                        >"Browse…"</button>
                                    </Show>
                                </div>
                            </div>
                            <label for="library-create-checkbox" class="row" style="gap:6px;align-items:center;font-size:0.84rem;">
                                <input
                                    id="library-create-checkbox"
                                    type="checkbox"
                                    prop:checked=library_create_flag
                                    on:change=move |ev| library_create_flag.set(event_target_checked(&ev))
                                />
                                <span>"Create a new Calibre library if metadata.db does not exist"</span>
                            </label>
                            <div class="row" style="gap:8px;">
                                <button type="submit" class="btn btn-primary btn-sm" disabled=move || library_switch_busy.get() || library_path_input.get().trim().is_empty()>
                                    "Switch Library"
                                </button>
                                <button type="button" class="btn btn-sm" on:click=move |_| library_modal_open.set(false)>"Cancel"</button>
                            </div>
                        </form>
                    </section>
                </div>
            </Show>

            // Upload / Add Book Modal (POST /api/books)
            <Show when=move || add_modal_open.get()>
                <div class="modal-backdrop" on:click=move |_| add_modal_open.set(false)>
                    <section
                        id="add-book-modal"
                        class="modal-card shortcuts-modal"
                        style="max-width:720px;max-height:90vh;overflow-y:auto;"
                        role="dialog"
                        aria-modal="true"
                        aria-labelledby="add-book-modal-title"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <div class="panel-header">
                            <h2 id="add-book-modal-title" class="panel-title">"Add / Upload Book"</h2>
                            <button type="button" class="btn btn-ghost btn-sm" aria-label="Close add book dialog" on:click=move |_| add_modal_open.set(false)>"×"</button>
                        </div>
                        <form class="stack" on:submit=on_create_book>
                            <Show when=move || add_error.get().is_some()>
                                <div class="banner banner-error" role="alert">
                                    {move || add_error.get().unwrap_or_default()}
                                </div>
                            </Show>
                            <div class="row" style="gap:10px;flex-wrap:wrap;">
                                <div class="field" style="flex:2;min-width:200px;">
                                    <label for="add-book-title">"Title (optional if format file supplies metadata)"</label>
                                    <input
                                        id="add-book-title"
                                        class="input"
                                        type="text"
                                        placeholder="Pride and Prejudice"
                                        prop:value=add_title
                                        on:input=move |ev| add_title.set(event_target_value(&ev))
                                    />
                                </div>
                                <div class="field" style="flex:2;min-width:180px;">
                                    <label for="add-book-authors">"Authors (comma-separated)"</label>
                                    <input
                                        id="add-book-authors"
                                        class="input"
                                        type="text"
                                        placeholder="Jane Austen"
                                        prop:value=add_authors
                                        on:input=move |ev| add_authors.set(event_target_value(&ev))
                                    />
                                </div>
                            </div>
                            <div class="row" style="gap:10px;flex-wrap:wrap;">
                                <div class="field" style="flex:2;min-width:160px;">
                                    <label for="add-book-tags">"Tags (comma-separated)"</label>
                                    <input
                                        id="add-book-tags"
                                        class="input"
                                        type="text"
                                        placeholder="classic, fiction"
                                        prop:value=add_tags
                                        on:input=move |ev| add_tags.set(event_target_value(&ev))
                                    />
                                </div>
                                <div class="field" style="flex:1;min-width:110px;">
                                    <label for="add-book-languages">"Languages"</label>
                                    <input
                                        id="add-book-languages"
                                        class="input"
                                        type="text"
                                        placeholder="eng"
                                        prop:value=add_languages
                                        on:input=move |ev| add_languages.set(event_target_value(&ev))
                                    />
                                </div>
                                <div class="field" style="flex:1;min-width:120px;">
                                    <label for="add-book-rating">"Rating"</label>
                                    <select
                                        id="add-book-rating"
                                        class="select"
                                        prop:value=move || add_rating.get().to_string()
                                        on:change=move |ev| {
                                            if let Ok(v) = event_target_value(&ev).parse::<i64>() {
                                                add_rating.set(v);
                                            }
                                        }
                                    >
                                        <option value="0">"Unrated"</option>
                                        <option value="2">"★ (1/5)"</option>
                                        <option value="4">"★★ (2/5)"</option>
                                        <option value="6">"★★★ (3/5)"</option>
                                        <option value="8">"★★★★ (4/5)"</option>
                                        <option value="10">"★★★★★ (5/5)"</option>
                                    </select>
                                </div>
                            </div>
                            <div class="row" style="gap:10px;flex-wrap:wrap;">
                                <div class="field" style="flex:2;min-width:140px;">
                                    <label for="add-book-series">"Series"</label>
                                    <input
                                        id="add-book-series"
                                        class="input"
                                        type="text"
                                        prop:value=add_series
                                        on:input=move |ev| add_series.set(event_target_value(&ev))
                                    />
                                </div>
                                <div class="field" style="flex:1;min-width:80px;">
                                    <label for="add-book-series-idx">"Index"</label>
                                    <input
                                        id="add-book-series-idx"
                                        class="input"
                                        type="number"
                                        step="0.5"
                                        prop:value=add_series_index
                                        on:input=move |ev| add_series_index.set(event_target_value(&ev))
                                    />
                                </div>
                                <div class="field" style="flex:2;min-width:140px;">
                                    <label for="add-book-publisher">"Publisher"</label>
                                    <input
                                        id="add-book-publisher"
                                        class="input"
                                        type="text"
                                        prop:value=add_publisher
                                        on:input=move |ev| add_publisher.set(event_target_value(&ev))
                                    />
                                </div>
                            </div>
                            <div class="field">
                                <label for="add-book-comments">"Comments / Synopsis"</label>
                                <textarea
                                    id="add-book-comments"
                                    class="textarea"
                                    rows="2"
                                    prop:value=add_comments
                                    on:input=move |ev| add_comments.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="field">
                                <label for="add-book-identifiers">"Identifiers (key: value per line)"</label>
                                <textarea
                                    id="add-book-identifiers"
                                    class="textarea mono"
                                    rows="2"
                                    placeholder="isbn: 9780141439518"
                                    prop:value=add_identifiers
                                    on:input=move |ev| add_identifiers.set(event_target_value(&ev))
                                />
                            </div>

                            <hr class="divider" />
                            <div class="panel-title">"Book Format Upload or Text Content"</div>
                            <div class="row" style="gap:10px;flex-wrap:wrap;align-items:flex-end;">
                                <div class="field" style="width:120px;">
                                    <label for="add-book-format">"Format"</label>
                                    <select
                                        id="add-book-format"
                                        class="select"
                                        prop:value=add_format
                                        on:change=move |ev| add_format.set(event_target_value(&ev))
                                    >
                                        <option value="EPUB">"EPUB"</option>
                                        <option value="TXT">"TXT"</option>
                                        <option value="MD">"MD"</option>
                                        <option value="HTML">"HTML"</option>
                                        <option value="FB2">"FB2"</option>
                                        <option value="PDF">"PDF"</option>
                                        <option value="AZW3">"AZW3"</option>
                                        <option value="MOBI">"MOBI"</option>
                                    </select>
                                </div>
                                <div class="field" style="flex:1;min-width:200px;">
                                    <label for="add-book-file">"Upload Format File"</label>
                                    <input
                                        id="add-book-file"
                                        class="input"
                                        type="file"
                                        accept=".epub,.txt,.md,.html,.htm,.xhtml,.fb2,.pdf,.azw3,.mobi,.rtf,.odt"
                                        on:change=move |ev| {
                                            if let Some(target) = ev.target()
                                                && let Ok(inp) = target.dyn_into::<HtmlInputElement>()
                                            {
                                                read_input_file_as_data_url(inp, move |name, data_url| {
                                                    if let Some(fmt) = infer_format_from_filename(&name) {
                                                        add_format.set(fmt);
                                                    }
                                                    let b64 = data_url
                                                        .split_once(',')
                                                        .map(|(_, rest)| rest.to_string())
                                                        .unwrap_or(data_url);
                                                    add_format_filename.set(name);
                                                    add_content_base64.set(Some(b64));
                                                });
                                            }
                                        }
                                    />
                                </div>
                            </div>
                            <Show when=move || !add_format_filename.get().is_empty()>
                                <div class="subtle" style="font-size:0.8rem;">
                                    {move || format!("Attached file: {}", add_format_filename.get())}
                                </div>
                            </Show>
                            <div class="field">
                                <label for="add-book-content-text">"Or Paste Text Content (used when no file uploaded)"</label>
                                <textarea
                                    id="add-book-content-text"
                                    class="textarea mono"
                                    rows="3"
                                    placeholder="Chapter 1\n\nIt is a truth universally acknowledged…"
                                    prop:value=add_content_text
                                    on:input=move |ev| add_content_text.set(event_target_value(&ev))
                                />
                            </div>

                            <div class="row" style="gap:12px;align-items:center;flex-wrap:wrap;">
                                <div class="field" style="flex:1;min-width:200px;">
                                    <label for="add-book-cover">"Cover Image (optional preview)"</label>
                                    <input
                                        id="add-book-cover"
                                        class="input"
                                        type="file"
                                        accept="image/jpeg,image/png,image/webp"
                                        on:change=move |ev| {
                                            if let Some(target) = ev.target()
                                                && let Ok(inp) = target.dyn_into::<HtmlInputElement>()
                                            {
                                                read_input_file_as_data_url(inp, move |_name, data_url| {
                                                    let b64 = data_url
                                                        .split_once(',')
                                                        .map(|(_, rest)| rest.to_string())
                                                        .unwrap_or_else(|| data_url.clone());
                                                    add_cover_base64.set(Some(b64));
                                                    add_cover_preview.set(Some(data_url));
                                                });
                                            }
                                        }
                                    />
                                </div>
                                <Show when=move || add_cover_preview.get().is_some()>
                                    <img
                                        src=move || add_cover_preview.get().unwrap_or_default()
                                        alt="Uploaded cover preview"
                                        style="width:68px;aspect-ratio:2/3;object-fit:cover;border-radius:6px;border:1px solid var(--border);"
                                    />
                                </Show>
                            </div>

                            <div class="stack" style="gap:6px;">
                                <div class="row-between">
                                    <strong style="font-size:0.84rem;">"Custom Columns (optional)"</strong>
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        on:click=move |_| {
                                            let id = next_cc_row_id.get_untracked();
                                            next_cc_row_id.set(id + 1);
                                            add_custom_rows.update(|rows| {
                                                rows.push(CustomColumnEditRow {
                                                    id,
                                                    label: String::new(),
                                                    kind: "text".to_string(),
                                                    value_text: String::new(),
                                                });
                                            });
                                        }
                                    >"+ Add Column"</button>
                                </div>
                                <For
                                    each=move || add_custom_rows.get()
                                    key=|r| r.id
                                    children=move |row| {
                                        let rid = row.id;
                                        view! {
                                            <div class="row" style="gap:6px;align-items:center;flex-wrap:wrap;">
                                                <input
                                                    class="input input-sm mono"
                                                    style="flex:1;min-width:90px;"
                                                    type="text"
                                                    aria-label="New book custom column label"
                                                    placeholder="label"
                                                    prop:value=row.label
                                                    on:input=move |ev| {
                                                        let v = event_target_value(&ev);
                                                        add_custom_rows.update(|list| {
                                                            if let Some(item) = list.iter_mut().find(|x| x.id == rid) {
                                                                item.label = v;
                                                            }
                                                        });
                                                    }
                                                />
                                                <select
                                                    class="select"
                                                    style="width:105px;"
                                                    aria-label="New book custom column type"
                                                    prop:value=row.kind
                                                    on:change=move |ev| {
                                                        let v = event_target_value(&ev);
                                                        add_custom_rows.update(|list| {
                                                            if let Some(item) = list.iter_mut().find(|x| x.id == rid) {
                                                                item.kind = v;
                                                            }
                                                        });
                                                    }
                                                >
                                                    <option value="text">"Text"</option>
                                                    <option value="multiple">"Multiple"</option>
                                                    <option value="int">"Int"</option>
                                                    <option value="float">"Float"</option>
                                                    <option value="bool">"Bool"</option>
                                                    <option value="rating">"Rating"</option>
                                                    <option value="date_time">"DateTime"</option>
                                                    <option value="series">"Series#idx"</option>
                                                </select>
                                                <input
                                                    class="input input-sm"
                                                    style="flex:1;min-width:95px;"
                                                    type="text"
                                                    aria-label="New book custom column value"
                                                    placeholder="value"
                                                    prop:value=row.value_text
                                                    on:input=move |ev| {
                                                        let v = event_target_value(&ev);
                                                        add_custom_rows.update(|list| {
                                                            if let Some(item) = list.iter_mut().find(|x| x.id == rid) {
                                                                item.value_text = v;
                                                            }
                                                        });
                                                    }
                                                />
                                                <button
                                                    type="button"
                                                    class="btn btn-ghost btn-sm"
                                                    aria-label="Remove new book custom column"
                                                    on:click=move |_| add_custom_rows.update(|list| list.retain(|x| x.id != rid))
                                                >"×"</button>
                                            </div>
                                        }
                                    }
                                />
                            </div>

                            <div class="row" style="justify-content:flex-end;gap:8px;">
                                <button type="button" class="btn btn-sm" on:click=move |_| add_modal_open.set(false)>"Cancel"</button>
                                <button type="submit" class="btn btn-primary btn-sm" disabled=add_busy>
                                    {move || if add_busy.get() { "Adding…" } else { "Create Book" }}
                                </button>
                            </div>
                        </form>
                    </section>
                </div>
            </Show>

            // Bulk Edit Modal (POST /api/books/bulk-edit)
            <Show when=move || bulk_modal_open.get()>
                <div class="modal-backdrop" on:click=move |_| bulk_modal_open.set(false)>
                    <section
                        id="bulk-edit-modal"
                        class="modal-card shortcuts-modal"
                        style="max-width:680px;max-height:90vh;overflow-y:auto;"
                        role="dialog"
                        aria-modal="true"
                        aria-labelledby="bulk-edit-modal-title"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <div class="panel-header">
                            <h2 id="bulk-edit-modal-title" class="panel-title">
                                {move || format!("Bulk Edit ({} book{})", selected_ids.get().len(), if selected_ids.get().len() == 1 { "" } else { "s" })}
                            </h2>
                            <button type="button" class="btn btn-ghost btn-sm" aria-label="Close bulk edit dialog" on:click=move |_| bulk_modal_open.set(false)>"×"</button>
                        </div>
                        <form class="stack" on:submit=on_bulk_edit_submit>
                            <p class="subtle" style="margin:0;font-size:0.82rem;">
                                "Leave fields blank or set to 'Unchanged' to preserve existing values."
                            </p>
                            <Show when=move || bulk_error.get().is_some()>
                                <div class="banner banner-error" role="alert">
                                    {move || bulk_error.get().unwrap_or_default()}
                                </div>
                            </Show>
                            <div class="row" style="gap:10px;flex-wrap:wrap;">
                                <div class="field" style="flex:1;min-width:160px;">
                                    <label for="bulk-title">"Overwrite Title"</label>
                                    <input id="bulk-title" class="input" type="text" prop:value=bulk_title on:input=move |ev| bulk_title.set(event_target_value(&ev)) />
                                </div>
                                <div class="field" style="flex:1;min-width:160px;">
                                    <label for="bulk-authors">"Overwrite Authors (CSV)"</label>
                                    <input id="bulk-authors" class="input" type="text" prop:value=bulk_authors on:input=move |ev| bulk_authors.set(event_target_value(&ev)) />
                                </div>
                            </div>
                            <div class="row" style="gap:10px;flex-wrap:wrap;">
                                <div class="field" style="flex:1;min-width:150px;">
                                    <label for="bulk-add-tags">"Add Tags (CSV)"</label>
                                    <input id="bulk-add-tags" class="input" type="text" prop:value=bulk_add_tags on:input=move |ev| bulk_add_tags.set(event_target_value(&ev)) />
                                </div>
                                <div class="field" style="flex:1;min-width:150px;">
                                    <label for="bulk-remove-tags">"Remove Tags (CSV)"</label>
                                    <input id="bulk-remove-tags" class="input" type="text" prop:value=bulk_remove_tags on:input=move |ev| bulk_remove_tags.set(event_target_value(&ev)) />
                                </div>
                            </div>
                            <div class="field">
                                <label for="bulk-replace-tags">"Replace All Tags (CSV, overrides Add/Remove)"</label>
                                <input id="bulk-replace-tags" class="input" type="text" prop:value=bulk_replace_tags on:input=move |ev| bulk_replace_tags.set(event_target_value(&ev)) />
                            </div>
                            <div class="row" style="gap:8px;flex-wrap:wrap;align-items:flex-end;">
                                <div class="field" style="width:130px;">
                                    <label for="bulk-series-mode">"Series Action"</label>
                                    <select id="bulk-series-mode" class="select" prop:value=bulk_series_mode on:change=move |ev| bulk_series_mode.set(event_target_value(&ev))>
                                        <option value="unchanged">"Unchanged"</option>
                                        <option value="set">"Set Series"</option>
                                        <option value="clear">"Clear"</option>
                                    </select>
                                </div>
                                <Show when=move || bulk_series_mode.get() == "set">
                                    <div class="field" style="flex:2;min-width:140px;">
                                        <label for="bulk-series">"Series Name"</label>
                                        <input id="bulk-series" class="input" type="text" prop:value=bulk_series on:input=move |ev| bulk_series.set(event_target_value(&ev)) />
                                    </div>
                                    <div class="field" style="flex:1;min-width:80px;">
                                        <label for="bulk-series-idx">"Index"</label>
                                        <input id="bulk-series-idx" class="input" type="number" step="0.5" prop:value=bulk_series_index on:input=move |ev| bulk_series_index.set(event_target_value(&ev)) />
                                    </div>
                                </Show>
                            </div>
                            <div class="row" style="gap:8px;flex-wrap:wrap;align-items:flex-end;">
                                <div class="field" style="width:130px;">
                                    <label for="bulk-pub-mode">"Publisher Action"</label>
                                    <select id="bulk-pub-mode" class="select" prop:value=bulk_publisher_mode on:change=move |ev| bulk_publisher_mode.set(event_target_value(&ev))>
                                        <option value="unchanged">"Unchanged"</option>
                                        <option value="set">"Set Publisher"</option>
                                        <option value="clear">"Clear"</option>
                                    </select>
                                </div>
                                <Show when=move || bulk_publisher_mode.get() == "set">
                                    <div class="field" style="flex:1;min-width:160px;">
                                        <label for="bulk-publisher">"Publisher Name"</label>
                                        <input id="bulk-publisher" class="input" type="text" prop:value=bulk_publisher on:input=move |ev| bulk_publisher.set(event_target_value(&ev)) />
                                    </div>
                                </Show>
                            </div>
                            <div class="row" style="gap:8px;flex-wrap:wrap;align-items:flex-end;">
                                <div class="field" style="width:130px;">
                                    <label for="bulk-rating-mode">"Rating Action"</label>
                                    <select id="bulk-rating-mode" class="select" prop:value=bulk_rating_mode on:change=move |ev| bulk_rating_mode.set(event_target_value(&ev))>
                                        <option value="unchanged">"Unchanged"</option>
                                        <option value="set">"Set Rating"</option>
                                        <option value="clear">"Clear"</option>
                                    </select>
                                </div>
                                <Show when=move || bulk_rating_mode.get() == "set">
                                    <div class="field" style="flex:1;min-width:140px;">
                                        <label for="bulk-rating">"Rating Value"</label>
                                        <select
                                            id="bulk-rating"
                                            class="select"
                                            prop:value=move || bulk_rating.get().to_string()
                                            on:change=move |ev| {
                                                if let Ok(v) = event_target_value(&ev).parse::<i64>() {
                                                    bulk_rating.set(v);
                                                }
                                            }
                                        >
                                            <option value="0">"Unrated"</option>
                                            <option value="2">"★ (1/5)"</option>
                                            <option value="4">"★★ (2/5)"</option>
                                            <option value="6">"★★★ (3/5)"</option>
                                            <option value="8">"★★★★ (4/5)"</option>
                                            <option value="10">"★★★★★ (5/5)"</option>
                                        </select>
                                    </div>
                                </Show>
                                <div class="field" style="flex:1;min-width:140px;">
                                    <label for="bulk-languages">"Languages (CSV)"</label>
                                    <input id="bulk-languages" class="input" type="text" placeholder="eng" prop:value=bulk_languages on:input=move |ev| bulk_languages.set(event_target_value(&ev)) />
                                </div>
                            </div>
                            <div class="row" style="gap:8px;flex-wrap:wrap;align-items:flex-end;">
                                <div class="field" style="width:130px;">
                                    <label for="bulk-comments-mode">"Comments Action"</label>
                                    <select id="bulk-comments-mode" class="select" prop:value=bulk_comments_mode on:change=move |ev| bulk_comments_mode.set(event_target_value(&ev))>
                                        <option value="unchanged">"Unchanged"</option>
                                        <option value="set">"Set Comments"</option>
                                        <option value="clear">"Clear"</option>
                                    </select>
                                </div>
                                <Show when=move || bulk_comments_mode.get() == "set">
                                    <div class="field" style="flex:1;min-width:200px;">
                                        <label for="bulk-comments">"Comments Text"</label>
                                        <textarea id="bulk-comments" class="textarea" rows="2" prop:value=bulk_comments on:input=move |ev| bulk_comments.set(event_target_value(&ev)) />
                                    </div>
                                </Show>
                            </div>
                            <div class="row" style="gap:10px;flex-wrap:wrap;">
                                <div class="field" style="flex:1;min-width:180px;">
                                    <label for="bulk-add-ids">"Add Identifiers (key: value lines)"</label>
                                    <textarea id="bulk-add-ids" class="textarea mono" rows="2" prop:value=bulk_add_identifiers on:input=move |ev| bulk_add_identifiers.set(event_target_value(&ev)) />
                                </div>
                                <div class="field" style="flex:1;min-width:150px;">
                                    <label for="bulk-rm-ids">"Remove Identifier Keys (CSV)"</label>
                                    <input id="bulk-rm-ids" class="input mono" type="text" placeholder="asin, mobi-asin" prop:value=bulk_remove_identifiers on:input=move |ev| bulk_remove_identifiers.set(event_target_value(&ev)) />
                                </div>
                            </div>
                            <div class="row" style="justify-content:flex-end;gap:8px;">
                                <button type="button" class="btn btn-sm" on:click=move |_| bulk_modal_open.set(false)>"Cancel"</button>
                                <button type="submit" class="btn btn-primary btn-sm" disabled=bulk_busy>
                                    {move || if bulk_busy.get() { "Applying…" } else { "Apply Bulk Edit" }}
                                </button>
                            </div>
                        </form>
                    </section>
                </div>
            </Show>

            // Trash / Recycle Bin Drawer (GET /api/trash + POST /api/books/{id}/restore)
            <Show when=move || trash_drawer_open.get()>
                <div class="drawer-backdrop" on:click=move |_| trash_drawer_open.set(false)>
                    <aside
                        id="trash-drawer"
                        class="drawer"
                        role="dialog"
                        aria-modal="true"
                        aria-labelledby="trash-drawer-title"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <div class="drawer-header">
                            <div>
                                <h2 id="trash-drawer-title" style="margin:0;font-family:var(--font-serif);font-size:1.3rem;">"Trash / Recycle Bin"</h2>
                                <div class="subtle">"Soft-deleted books stored in .caltrash/"</div>
                            </div>
                            <div class="row" style="gap:6px;">
                                <button type="button" class="btn btn-sm" aria-label="Refresh trash list" on:click=move |_| fetch_trash()>"↻ Refresh"</button>
                                <button type="button" class="btn btn-ghost btn-sm" aria-label="Close trash drawer" on:click=move |_| trash_drawer_open.set(false)>"×"</button>
                            </div>
                        </div>
                        <div class="drawer-body stack">
                            <Show when=move || trash_error.get().is_some()>
                                <div class="banner banner-error" role="alert">
                                    {move || trash_error.get().unwrap_or_default()}
                                </div>
                            </Show>
                            <Show
                                when=move || !trash_loading.get()
                                fallback=move || view! { <p class="muted">"Loading trashed books…"</p> }
                            >
                                <Show
                                    when=move || !trash_items.get().is_empty()
                                    fallback=move || view! { <p class="subtle">"Trash is empty."</p> }
                                >
                                    <div class="stack" style="gap:8px;">
                                        <For
                                            each=move || trash_items.get()
                                            key=|t| t.id
                                            children=move |item| {
                                                let tid = item.id;
                                                let authors = if item.authors.is_empty() {
                                                    "Unknown author".to_string()
                                                } else {
                                                    item.authors.join(", ")
                                                };
                                                let fmts = item.formats.join(", ");
                                                let series_info = item.series.map(|s| format!("{s} #{}", item.series_index));
                                                let tags_info = item.tags.join(", ");
                                                view! {
                                                    <div class="card" style="padding:10px;background:var(--bg-elev);">
                                                        <div class="row-between" style="gap:8px;align-items:flex-start;">
                                                            <div style="min-width:0;">
                                                                <strong>{item.title.clone()}</strong>
                                                                <div class="muted" style="font-size:0.84rem;">{authors}</div>
                                                                <div class="subtle mono" style="font-size:0.75rem;">
                                                                    {format!("Deleted: {}", item.deleted_at)}
                                                                </div>
                                                                {(!fmts.is_empty()).then(|| view! {
                                                                    <div class="subtle" style="font-size:0.78rem;">{format!("Formats: {fmts}")}</div>
                                                                })}
                                                                {series_info.map(|si| view! {
                                                                    <div class="subtle" style="font-size:0.78rem;">{format!("Series: {si}")}</div>
                                                                })}
                                                                {(!tags_info.is_empty()).then(|| view! {
                                                                    <div class="subtle" style="font-size:0.78rem;">{format!("Tags: {tags_info}")}</div>
                                                                })}
                                                            </div>
                                                            <button
                                                                type="button"
                                                                class="btn btn-primary btn-sm"
                                                                disabled=move || restoring_id.get() == Some(tid)
                                                                on:click=move |_| on_restore_book(tid)
                                                            >
                                                                {move || if restoring_id.get() == Some(tid) { "Restoring…" } else { "Restore" }}
                                                            </button>
                                                        </div>
                                                    </div>
                                                }
                                            }
                                        />
                                    </div>
                                </Show>
                            </Show>
                        </div>
                    </aside>
                </div>
            </Show>

            // Convert & EPUB Polish Dialog (POST /api/books/{id}/convert & /polish)
            <Show when=move || cp_book.get().is_some()>
                {move || {
                    let Some(book) = cp_book.get() else {
                        return view! { <div /> }.into_any();
                    };
                    let available_fmts: Vec<String> = book
                        .formats
                        .iter()
                        .map(|f| f.format.to_ascii_uppercase())
                        .collect();
                    let has_epub = available_fmts.iter().any(|f| f == "EPUB");
                    view! {
                        <div class="modal-backdrop" on:click=move |_| cp_book.set(None)>
                            <section
                                id="convert-polish-modal"
                                class="modal-card shortcuts-modal"
                                style="max-width:640px;max-height:90vh;overflow-y:auto;"
                                role="dialog"
                                aria-modal="true"
                                aria-labelledby="cp-modal-title"
                                on:click=|ev| ev.stop_propagation()
                            >
                                <div class="panel-header">
                                    <h2 id="cp-modal-title" class="panel-title">
                                        {format!("Convert & Polish — {}", book.title)}
                                    </h2>
                                    <button type="button" class="btn btn-ghost btn-sm" aria-label="Close convert and polish dialog" on:click=move |_| cp_book.set(None)>"×"</button>
                                </div>
                                <div class="chip-row" role="tablist" aria-label="Convert and polish tabs" style="margin-bottom:10px;">
                                    <button
                                        type="button"
                                        role="tab"
                                        class=move || if cp_tab.get() == "convert" { "chip active" } else { "chip" }
                                        aria-selected=move || (cp_tab.get() == "convert").to_string()
                                        on:click=move |_| cp_tab.set("convert".to_string())
                                    >"Convert Format"</button>
                                    <button
                                        type="button"
                                        role="tab"
                                        class=move || if cp_tab.get() == "polish" { "chip active" } else { "chip" }
                                        aria-selected=move || (cp_tab.get() == "polish").to_string()
                                        on:click=move |_| cp_tab.set("polish".to_string())
                                    >"EPUB Polish (8 Options)"</button>
                                </div>

                                <Show when=move || cp_error.get().is_some()>
                                    <div class="banner banner-error" role="alert" style="margin-bottom:10px;">
                                        {move || cp_error.get().unwrap_or_default()}
                                    </div>
                                </Show>

                                // Tab 1: Convert
                                <Show when=move || cp_tab.get() == "convert">
                                    <form class="stack" on:submit=on_run_convert>
                                        <div class="row" style="gap:10px;flex-wrap:wrap;">
                                            <div class="field" style="flex:1;min-width:140px;">
                                                <label for="conv-source-fmt">"Source Format"</label>
                                                <select
                                                    id="conv-source-fmt"
                                                    class="select"
                                                    prop:value=cp_source_fmt
                                                    on:change=move |ev| cp_source_fmt.set(event_target_value(&ev))
                                                >
                                                    <option value="">"Auto (best readable)"</option>
                                                    {available_fmts.clone().into_iter().map(|f| {
                                                        let f_val = f.clone();
                                                        view! {
                                                            <option value=f_val>{f}</option>
                                                        }
                                                    }).collect_view()}
                                                </select>
                                            </div>
                                            <div class="field" style="flex:1;min-width:140px;">
                                                <label for="conv-target-fmt">"Target Format"</label>
                                                <select
                                                    id="conv-target-fmt"
                                                    class="select"
                                                    prop:value=cp_target_fmt
                                                    on:change=move |ev| cp_target_fmt.set(event_target_value(&ev))
                                                >
                                                    <option value="EPUB">"EPUB"</option>
                                                    <option value="TXT">"TXT"</option>
                                                    <option value="MD">"Markdown (MD)"</option>
                                                    <option value="HTML">"HTML"</option>
                                                </select>
                                            </div>
                                        </div>
                                        <div class="stack" style="gap:6px;">
                                            <label class="row" style="gap:8px;cursor:pointer;" for="conv-replace">
                                                <input id="conv-replace" type="checkbox" prop:checked=cp_replace on:change=move |ev| cp_replace.set(event_target_checked(&ev)) />
                                                <span>"Replace existing target format if present"</span>
                                            </label>
                                            <label class="row" style="gap:8px;cursor:pointer;" for="conv-smarten">
                                                <input id="conv-smarten" type="checkbox" prop:checked=cp_conv_smarten on:change=move |ev| cp_conv_smarten.set(event_target_checked(&ev)) />
                                                <span>"Smarten punctuation (curly quotes, em-dashes)"</span>
                                            </label>
                                            <label class="row" style="gap:8px;cursor:pointer;" for="conv-heuristic">
                                                <input id="conv-heuristic" type="checkbox" prop:checked=cp_conv_heuristic on:change=move |ev| cp_conv_heuristic.set(event_target_checked(&ev)) />
                                                <span>"Heuristic cleanup (de-hyphenate & normalize spacing)"</span>
                                            </label>
                                            <label class="row" style="gap:8px;cursor:pointer;" for="conv-toc">
                                                <input id="conv-toc" type="checkbox" prop:checked=cp_conv_toc on:change=move |ev| cp_conv_toc.set(event_target_checked(&ev)) />
                                                <span>"Generate Table of Contents"</span>
                                            </label>
                                        </div>
                                        <div class="field">
                                            <label for="conv-chapter-regex">"Chapter Detection Regex (optional)"</label>
                                            <input
                                                id="conv-chapter-regex"
                                                class="input mono"
                                                type="text"
                                                placeholder="^Chapter \\d+"
                                                prop:value=cp_conv_chapter_regex
                                                on:input=move |ev| cp_conv_chapter_regex.set(event_target_value(&ev))
                                            />
                                        </div>
                                        <div class="field">
                                            <label for="conv-css-rules">"CSS Transform Rules (one property: value per line)"</label>
                                            <textarea
                                                id="conv-css-rules"
                                                class="textarea mono"
                                                rows="2"
                                                placeholder="font-size: 1em"
                                                prop:value=cp_conv_css_rules
                                                on:input=move |ev| cp_conv_css_rules.set(event_target_value(&ev))
                                            />
                                        </div>
                                        <Show when=move || cp_convert_result.get().is_some()>
                                            {move || cp_convert_result.get().map(|res| view! {
                                                <div class="card" style="padding:10px;background:var(--bg-elev);">
                                                    <span class="badge badge-ok">"Converted"</span>
                                                    <span style="margin-left:8px;">
                                                        {format!("Book #{}: {} → {} ({})", res.book_id, res.source_format, res.target_format, format_bytes(res.size_bytes as u64))}
                                                    </span>
                                                </div>
                                            })}
                                        </Show>
                                        <div class="row" style="justify-content:flex-end;gap:8px;">
                                            <button type="button" class="btn btn-sm" on:click=move |_| cp_book.set(None)>"Close"</button>
                                            <button type="submit" class="btn btn-primary btn-sm" disabled=cp_busy>
                                                {move || if cp_busy.get() { "Converting…" } else { "Run Conversion" }}
                                            </button>
                                        </div>
                                    </form>
                                </Show>

                                // Tab 2: EPUB Polish (all 8 PolishOptions checkboxes)
                                <Show when=move || cp_tab.get() == "polish">
                                    <form class="stack" on:submit=on_run_polish>
                                        {(!has_epub).then(|| view! {
                                            <div class="banner banner-error" role="alert">
                                                "This book does not have an EPUB format yet. Convert it to EPUB first."
                                            </div>
                                        })}
                                        <div class="stack" style="gap:8px;">
                                            <label class="row" style="gap:8px;cursor:pointer;" for="polish-smarten">
                                                <input
                                                    id="polish-smarten"
                                                    type="checkbox"
                                                    prop:checked=move || cp_polish_opts.get().smarten_punctuation
                                                    on:change=move |ev| {
                                                        let v = event_target_checked(&ev);
                                                        cp_polish_opts.update(|o| o.smarten_punctuation = v);
                                                    }
                                                />
                                                <span>"Smarten punctuation (quotes, dashes, ellipses)"</span>
                                            </label>
                                            <label class="row" style="gap:8px;cursor:pointer;" for="polish-rm-css">
                                                <input
                                                    id="polish-rm-css"
                                                    type="checkbox"
                                                    prop:checked=move || cp_polish_opts.get().remove_unused_css
                                                    on:change=move |ev| {
                                                        let v = event_target_checked(&ev);
                                                        cp_polish_opts.update(|o| o.remove_unused_css = v);
                                                    }
                                                />
                                                <span>"Remove unused CSS rules"</span>
                                            </label>
                                            <label class="row" style="gap:8px;cursor:pointer;" for="polish-rm-img">
                                                <input
                                                    id="polish-rm-img"
                                                    type="checkbox"
                                                    prop:checked=move || cp_polish_opts.get().remove_unused_images
                                                    on:change=move |ev| {
                                                        let v = event_target_checked(&ev);
                                                        cp_polish_opts.update(|o| o.remove_unused_images = v);
                                                    }
                                                />
                                                <span>"Remove unused images (preserves cover)"</span>
                                            </label>
                                            <label class="row" style="gap:8px;cursor:pointer;" for="polish-ins-jacket">
                                                <input
                                                    id="polish-ins-jacket"
                                                    type="checkbox"
                                                    prop:checked=move || cp_polish_opts.get().insert_jacket
                                                    on:change=move |ev| {
                                                        let v = event_target_checked(&ev);
                                                        cp_polish_opts.update(|o| o.insert_jacket = v);
                                                    }
                                                />
                                                <span>"Insert/update book jacket page"</span>
                                            </label>
                                            <label class="row" style="gap:8px;cursor:pointer;" for="polish-rm-jacket">
                                                <input
                                                    id="polish-rm-jacket"
                                                    type="checkbox"
                                                    prop:checked=move || cp_polish_opts.get().remove_jacket
                                                    on:change=move |ev| {
                                                        let v = event_target_checked(&ev);
                                                        cp_polish_opts.update(|o| o.remove_jacket = v);
                                                    }
                                                />
                                                <span>"Remove existing book jacket page"</span>
                                            </label>
                                            <label class="row" style="gap:8px;cursor:pointer;" for="polish-add-shy">
                                                <input
                                                    id="polish-add-shy"
                                                    type="checkbox"
                                                    prop:checked=move || cp_polish_opts.get().add_soft_hyphens
                                                    on:change=move |ev| {
                                                        let v = event_target_checked(&ev);
                                                        cp_polish_opts.update(|o| o.add_soft_hyphens = v);
                                                    }
                                                />
                                                <span>"Add soft hyphens"</span>
                                            </label>
                                            <label class="row" style="gap:8px;cursor:pointer;" for="polish-rm-shy">
                                                <input
                                                    id="polish-rm-shy"
                                                    type="checkbox"
                                                    prop:checked=move || cp_polish_opts.get().remove_soft_hyphens
                                                    on:change=move |ev| {
                                                        let v = event_target_checked(&ev);
                                                        cp_polish_opts.update(|o| o.remove_soft_hyphens = v);
                                                    }
                                                />
                                                <span>"Remove soft hyphens"</span>
                                            </label>
                                            <label class="row" style="gap:8px;cursor:pointer;" for="polish-epub3">
                                                <input
                                                    id="polish-epub3"
                                                    type="checkbox"
                                                    prop:checked=move || cp_polish_opts.get().upgrade_epub3
                                                    on:change=move |ev| {
                                                        let v = event_target_checked(&ev);
                                                        cp_polish_opts.update(|o| o.upgrade_epub3 = v);
                                                    }
                                                />
                                                <span>"Upgrade book internals to EPUB 3"</span>
                                            </label>
                                        </div>

                                        <Show when=move || cp_polish_report.get().is_some()>
                                            {move || cp_polish_report.get().map(|res| {
                                                let rep = res.report;
                                                view! {
                                                    <div class="card stack" style="padding:10px;background:var(--bg-elev);gap:4px;">
                                                        <div class="row-between">
                                                            <span class="badge badge-ok">"Polished"</span>
                                                            <span class="subtle mono">{format!("Book #{} · {}", res.book_id, format_bytes(res.size_bytes as u64))}</span>
                                                        </div>
                                                        <div class="meta-grid" style="font-size:0.82rem;">
                                                            <span class="meta-key">"Smartened files"</span><span>{rep.smartened_files}</span>
                                                            <span class="meta-key">"Removed CSS rules"</span><span>{rep.removed_css_rules}</span>
                                                            <span class="meta-key">"Removed images"</span><span>{rep.removed_images.len()}</span>
                                                            <span class="meta-key">"Jacket inserted / removed"</span><span>{format!("{} / {}", rep.jacket_inserted, rep.jacket_removed)}</span>
                                                            <span class="meta-key">"Soft hyphens +/-"</span><span>{format!("+{} / -{}", rep.soft_hyphens_added, rep.soft_hyphens_removed)}</span>
                                                            <span class="meta-key">"EPUB 3 upgraded"</span><span>{if rep.upgraded_epub3 { "Yes" } else { "No" }}</span>
                                                            <span class="meta-key">"Metadata / Cover"</span><span>{format!("{} / {}", rep.metadata_updated, rep.cover_embedded)}</span>
                                                        </div>
                                                    </div>
                                                }
                                            })}
                                        </Show>
                                        <div class="row" style="justify-content:flex-end;gap:8px;">
                                            <button type="button" class="btn btn-sm" on:click=move |_| cp_book.set(None)>"Close"</button>
                                            <button type="submit" class="btn btn-primary btn-sm" disabled=move || cp_busy.get() || !has_epub>
                                                {move || if cp_busy.get() { "Polishing…" } else { "Polish EPUB" }}
                                            </button>
                                        </div>
                                    </form>
                                </Show>
                            </section>
                        </div>
                    }.into_any()
                }}
            </Show>

            // Keyboard-accessible Command Palette (Ctrl+K / Ctrl+F1)
            <Show when=move || palette_open.get()>
                <div class="modal-backdrop" on:click=move |_| palette_open.set(false)>
                    <section
                        id="command-palette-modal"
                        class="modal-card"
                        style="max-width:560px;width:92vw;"
                        role="dialog"
                        aria-modal="true"
                        aria-labelledby="cmd-palette-title"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <div class="panel-header">
                            <h2 id="cmd-palette-title" class="panel-title">"Command Palette"</h2>
                            <div class="row" style="gap:6px;align-items:center;">
                                <span class="subtle mono" style="font-size:0.75rem;">{tauri_bridge::command_palette_hint()}</span>
                                <button type="button" class="btn btn-ghost btn-sm" aria-label="Close command palette" on:click=move |_| palette_open.set(false)>"×"</button>
                            </div>
                        </div>
                        <div class="field" style="margin-bottom:10px;">
                            <label for="cmd-palette-input">"Filter library actions"</label>
                            <input
                                node_ref=palette_input_ref
                                id="cmd-palette-input"
                                class="input"
                                type="search"
                                placeholder="Type a command (e.g. add, bulk, trash, convert, polish)…"
                                prop:value=palette_query
                                on:input=move |ev| {
                                    palette_query.set(event_target_value(&ev));
                                    palette_active_idx.set(0);
                                }
                            />
                        </div>
                        <div role="listbox" aria-label="Library commands" class="stack" style="gap:4px;max-height:50vh;overflow-y:auto;">
                            {move || {
                                let matches = filtered_palette_entries(&palette_query.get());
                                if matches.is_empty() {
                                    return view! { <p class="subtle" style="margin:6px 0;">"No matching commands."</p> }.into_any();
                                }
                                let active = palette_active_idx.get();
                                matches
                                    .into_iter()
                                    .enumerate()
                                    .map(|(idx, entry)| {
                                        let eid = entry.id;
                                        let is_active = idx == active;
                                        view! {
                                            <button
                                                type="button"
                                                role="option"
                                                aria-selected=is_active.to_string()
                                                class=if is_active { "tag-cat-btn active" } else { "tag-cat-btn" }
                                                style="width:100%;text-align:left;padding:8px 10px;border-radius:6px;display:flex;justify-content:space-between;align-items:center;gap:8px;"
                                                on:mouseenter=move |_| palette_active_idx.set(idx)
                                                on:click=move |_| execute_palette_action(eid)
                                            >
                                                <div style="min-width:0;">
                                                    <div style="font-weight:600;">{entry.title}</div>
                                                    <div class="subtle" style="font-size:0.78rem;">{entry.hint}</div>
                                                </div>
                                                <span class="mono subtle" style="font-size:0.72rem;">"↵"</span>
                                            </button>
                                        }
                                    })
                                    .collect_view()
                                    .into_any()
                            }}
                        </div>
                    </section>
                </div>
            </Show>

            // Quickview Read-Only Preview Drawer (`Q`)
            <Show when=move || quickview_book.get().is_some()>
                {move || {
                    let Some(book) = quickview_book.get() else {
                        return view! { <div /> }.into_any();
                    };
                    let book_edit = book.clone();
                    let book_id = book.id;
                    let book_title_rate = book.title.clone();
                    let read_href = format!("/read/{book_id}");
                    let studio_href = format!("/studio/{book_id}");
                    let client = state.client();
                    let cover_src = move || state.api_url(&format!("/api/books/{book_id}/cover"));
                    let cover_alt = format_book_cover_alt(&book);
                    let has_cover = book.has_cover;
                    let formats = book.formats.clone();
                    let dl_title = book.title.clone();
                    let current_rating = book.rating.unwrap_or(0);
                    let mod_date = format_short_date(&book);
                    let tags_text = if book.tags.is_empty() {
                        "—".to_string()
                    } else {
                        book.tags.join(", ")
                    };
                    view! {
                        <div class="drawer-backdrop quickview-backdrop" on:click=move |_| quickview_book.set(None)>
                            <aside
                                id="quickview-drawer"
                                class="drawer"
                                role="dialog"
                                aria-modal="true"
                                aria-labelledby="quickview-title"
                                on:click=|ev| ev.stop_propagation()
                            >
                                <div class="drawer-header">
                                    <div>
                                        <div class="subtle" style="font-size:0.72rem;text-transform:uppercase;letter-spacing:0.1em;">"Quickview (Q)"</div>
                                        <h2 id="quickview-title" style="margin:2px 0 0;font-family:var(--font-serif);font-size:1.3rem;">{book.title.clone()}</h2>
                                        <div class="muted">{book.primary_author()}</div>
                                    </div>
                                    <button
                                        type="button"
                                        class="btn btn-ghost btn-sm"
                                        aria-label="Close quickview preview"
                                        on:click=move |_| quickview_book.set(None)
                                    >"×"</button>
                                </div>

                                <div class="drawer-body stack">
                                    <div class="row" style="align-items:flex-start;gap:14px;flex-wrap:nowrap;">
                                        <Show when=move || has_cover>
                                            <img
                                                src=cover_src
                                                alt=cover_alt.clone()
                                                style="width:104px;aspect-ratio:2/3;object-fit:cover;border-radius:8px;border:1px solid var(--border);flex-shrink:0;"
                                            />
                                        </Show>
                                        <div class="meta-grid" style="flex:1;">
                                            <span class="meta-key">"Series"</span>
                                            <span>{book.series.clone().map(|s| format!("{s} #{}", book.series_index)).unwrap_or_else(|| "—".to_string())}</span>
                                            <span class="meta-key">"Publisher"</span>
                                            <span>{book.publisher.clone().unwrap_or_else(|| "—".to_string())}</span>
                                            <span class="meta-key">"Tags"</span>
                                            <span>{tags_text}</span>
                                            <span class="meta-key">"Languages"</span>
                                            <span>{if book.languages.is_empty() { "—".to_string() } else { book.languages.join(", ") }}</span>
                                            <span class="meta-key">"Modified"</span>
                                            <span class="mono subtle">{mod_date}</span>
                                        </div>
                                    </div>

                                    // Inline Star Rating & Series Quick-Edit
                                    <div class="card stack" style="padding:10px 12px;gap:10px;background:var(--bg-elev);">
                                        <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                                            <span style="font-size:0.82rem;font-weight:600;">"Quick Rating"</span>
                                            <div class="inline-star-group" role="group" aria-label=format!("Quick rate {book_title_rate}")>
                                                {(1i64..=5).map(|star| {
                                                    let val = star * 2;
                                                    let filled = current_rating >= val;
                                                    let next_val = if current_rating == val { None } else { Some(val) };
                                                    view! {
                                                        <button
                                                            type="button"
                                                            class=if filled { "inline-star-btn filled" } else { "inline-star-btn" }
                                                            aria-label=format!("Rate {book_title_rate} {star} of 5 stars")
                                                            aria-pressed=filled.to_string()
                                                            disabled=move || saving_inline_id.get() == Some(book_id)
                                                            on:click=move |_| quick_update_rating(book_id, next_val)
                                                        >{if filled { "★" } else { "☆" }}</button>
                                                    }
                                                }).collect_view()}
                                                <button
                                                    type="button"
                                                    class="btn btn-ghost btn-sm"
                                                    aria-label="Clear rating"
                                                    disabled=move || saving_inline_id.get() == Some(book_id) || current_rating == 0
                                                    on:click=move |_| quick_update_rating(book_id, None)
                                                >"Clear"</button>
                                            </div>
                                        </div>
                                        <form
                                            class="row"
                                            style="gap:6px;flex-wrap:wrap;align-items:flex-end;"
                                            on:submit=move |ev| {
                                                ev.prevent_default();
                                                quick_update_series(book_id, qv_series_name.get_untracked(), qv_series_index.get_untracked());
                                            }
                                        >
                                            <div class="field" style="flex:2;min-width:130px;">
                                                <label for="qv-series-name" style="font-size:0.76rem;">"Series"</label>
                                                <input
                                                    id="qv-series-name"
                                                    class="input input-sm"
                                                    type="text"
                                                    placeholder="Series name"
                                                    prop:value=qv_series_name
                                                    on:input=move |ev| qv_series_name.set(event_target_value(&ev))
                                                />
                                            </div>
                                            <div class="field" style="width:74px;">
                                                <label for="qv-series-idx" style="font-size:0.76rem;">"Index"</label>
                                                <input
                                                    id="qv-series-idx"
                                                    class="input input-sm"
                                                    type="number"
                                                    step="0.5"
                                                    placeholder="1"
                                                    prop:value=qv_series_index
                                                    on:input=move |ev| qv_series_index.set(event_target_value(&ev))
                                                />
                                            </div>
                                            <button
                                                type="submit"
                                                class="btn btn-sm btn-primary"
                                                disabled=move || saving_inline_id.get() == Some(book_id)
                                            >"Save Series"</button>
                                        </form>
                                    </div>

                                    {book.comments.clone().filter(|c| !c.trim().is_empty()).map(|c| view! {
                                        <div class="card" style="padding:12px;font-family:var(--font-serif);font-size:0.94rem;line-height:1.55;">
                                            {c}
                                        </div>
                                    })}

                                    <div>
                                        <div class="panel-title mb-1">"Formats & Downloads"</div>
                                        <div class="chip-row">
                                            {if formats.is_empty() {
                                                view! { <span class="subtle">"No files attached."</span> }.into_any()
                                            } else {
                                                formats.into_iter().map(|fmt| {
                                                    let href = client.format_url(book_id, &fmt.format);
                                                    let size = format_bytes(fmt.uncompressed_size.max(0) as u64);
                                                    let fname = sanitize_download_filename(&dl_title, &fmt.format);
                                                    let label = format!("↓ {} ({size})", fmt.format);
                                                    if tauri_bridge::is_tauri_runtime() {
                                                        view! {
                                                            <button
                                                                type="button"
                                                                class="btn btn-sm"
                                                                on:click=move |_| trigger_native_save(href.clone(), fname.clone())
                                                            >{label}</button>
                                                        }.into_any()
                                                    } else {
                                                        view! {
                                                            <a class="btn btn-sm" href=href target="_blank" rel="noopener">{label}</a>
                                                        }.into_any()
                                                    }
                                                }).collect_view().into_any()
                                            }}
                                        </div>
                                    </div>
                                </div>

                                <div class="drawer-footer">
                                    <A href=read_href attr:class="btn btn-primary">"♫ Read"</A>
                                    <A href=studio_href attr:class="btn">"◉ Studio"</A>
                                    <button
                                        type="button"
                                        class="btn"
                                        on:click=move |_| {
                                            quickview_book.set(None);
                                            open_book(book_edit.clone());
                                        }
                                    >"✎ Edit Metadata"</button>
                                </div>
                            </aside>
                        </div>
                    }.into_any()
                }}
            </Show>

            // Right-Click Context Menu for Book Cards & Table Rows
            <Show when=move || context_menu.get().is_some()>
                {move || {
                    let Some(ctx) = context_menu.get() else {
                        return view! { <div /> }.into_any();
                    };
                    let book = ctx.book;
                    let bid = book.id;
                    let title = book.title.clone();
                    let title_aria = title.clone();
                    let title_for_win = title.clone();
                    let path_reveal = book.path.clone();
                    let b_qv = book.clone();
                    let b_edit = book.clone();
                    let b_cp = book.clone();
                    let menu_style = format!("left:{}px;top:{}px;", ctx.x.round() as i32, ctx.y.round() as i32);
                    view! {
                        <div
                            class="context-menu-backdrop"
                            on:click=move |_| context_menu.set(None)
                            on:contextmenu=move |ev| {
                                ev.prevent_default();
                                context_menu.set(None);
                            }
                        >
                            <div
                                id="book-context-menu"
                                class="context-menu"
                                role="menu"
                                aria-label=format!("Actions for {title_aria}")
                                style=menu_style
                                on:click=|ev| ev.stop_propagation()
                            >
                                <div class="context-menu-title truncate">{title.clone()}</div>
                                <div class="context-menu-divider" role="separator"></div>
                                <button
                                    type="button"
                                    class="context-menu-item"
                                    role="menuitem"
                                    on:click=move |_| {
                                        context_menu.set(None);
                                        nav_to(format!("/read/{bid}"));
                                    }
                                >"♫ Read"</button>
                                <button
                                    type="button"
                                    class="context-menu-item"
                                    role="menuitem"
                                    on:click=move |_| {
                                        context_menu.set(None);
                                        nav_to(format!("/studio/{bid}"));
                                    }
                                >"◉ Audiobook Studio"</button>
                                <button
                                    type="button"
                                    class="context-menu-item"
                                    role="menuitem"
                                    on:click=move |_| {
                                        context_menu.set(None);
                                        open_quickview(b_qv.clone());
                                    }
                                >
                                    <span>"👁 Quickview"</span>
                                    <span class="subtle mono" style="font-size:0.72rem;">"Q"</span>
                                </button>
                                <button
                                    type="button"
                                    class="context-menu-item"
                                    role="menuitem"
                                    on:click=move |_| {
                                        context_menu.set(None);
                                        open_book(b_edit.clone());
                                    }
                                >"✎ Edit Metadata"</button>
                                <button
                                    type="button"
                                    class="context-menu-item"
                                    role="menuitem"
                                    on:click=move |_| {
                                        context_menu.set(None);
                                        open_convert_polish(b_cp.clone(), "convert");
                                    }
                                >"↻ Convert / Polish"</button>
                                <Show when=move || state.is_desktop_runtime.get()>
                                    <button
                                        type="button"
                                        class="context-menu-item"
                                        role="menuitem"
                                        on:click={
                                            let t = title_for_win.clone();
                                            move |_| {
                                                context_menu.set(None);
                                                open_book_in_new_window(bid, t.clone());
                                            }
                                        }
                                    >"🪟 Open in New Window"</button>
                                    <button
                                        type="button"
                                        class="context-menu-item"
                                        role="menuitem"
                                        on:click={
                                            let p = path_reveal.clone();
                                            move |_| {
                                                context_menu.set(None);
                                                reveal_book_folder(bid, p.clone());
                                            }
                                        }
                                    >"📂 Open Book Folder"</button>
                                </Show>
                                <div class="context-menu-divider" role="separator"></div>
                                <button
                                    type="button"
                                    class="context-menu-item context-menu-item-danger"
                                    role="menuitem"
                                    on:click=move |_| {
                                        context_menu.set(None);
                                        on_delete_book(bid);
                                    }
                                >"🗑 Move to Trash"</button>
                            </div>
                        </div>
                    }.into_any()
                }}
            </Show>

            <CategoryManagerModal
                open=cat_manager_open
                categories=mihon_categories
                selected_category=active_category_id
                on_changed=Callback::new(move |_| {
                    cat_refresh_tick.update(|t| *t = t.wrapping_add(1));
                })
            />

            {
                let series_hub_cover_id = Signal::derive(move || {
                    let name = series_hub_name.get()?;
                    let target = name.trim();
                    books.with(|list| {
                        let mut candidates: Vec<&BookRecordDto> = list
                            .iter()
                            .filter(|b| {
                                b.has_cover
                                    && b.series
                                        .as_deref()
                                        .map(str::trim)
                                        .is_some_and(|s| s == target)
                            })
                            .collect();
                        candidates.sort_by(|a, b| {
                            a.series_index
                                .partial_cmp(&b.series_index)
                                .unwrap_or(std::cmp::Ordering::Equal)
                                .then_with(|| a.id.cmp(&b.id))
                        });
                        candidates.first().map(|b| b.id)
                    })
                });
                view! {
                    <SeriesHubDrawer
                        series_name=series_hub_name
                        cover_book_id=series_hub_cover_id
                        on_open_book=Callback::new(move |id: i64| {
                            state.record_last_opened_book(id);
                            nav_to(format!("/read/{id}"));
                        })
                        on_changed=Callback::new(move |_| {
                            state.request_library_refresh();
                        })
                    />
                }
            }
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_types::FormatInfoDto;

    fn sample_book(
        id: i64,
        title: &str,
        author: &str,
        series: Option<&str>,
        series_index: f64,
        rating: Option<i64>,
        fmt: &str,
        modified: &str,
    ) -> BookRecordDto {
        BookRecordDto {
            id,
            title: title.to_string(),
            sort: Some(title.to_string()),
            authors: vec![author.to_string()],
            author_sort: Some(author.to_string()),
            tags: Vec::new(),
            series: series.map(str::to_string),
            series_index,
            publisher: None,
            comments: None,
            rating,
            languages: Vec::new(),
            identifiers: BTreeMap::new(),
            custom_columns: BTreeMap::new(),
            formats: if fmt.is_empty() {
                Vec::new()
            } else {
                vec![FormatInfoDto {
                    format: fmt.to_string(),
                    name: format!("book.{}", fmt.to_ascii_lowercase()),
                    uncompressed_size: 100,
                    path: String::new(),
                }]
            },
            path: String::new(),
            uuid: None,
            timestamp: None,
            pubdate: None,
            last_modified: modified.to_string(),
            has_cover: false,
        }
    }

    #[test]
    fn sort_comparator_handles_all_columns_and_empty_series() {
        let b1 = sample_book(1, "Dune", "Herbert, Frank", Some("Dune"), 1.0, Some(10), "EPUB", "2026-01-02");
        let b2 = sample_book(2, "Children of Dune", "Herbert, Frank", Some("Dune"), 3.0, Some(8), "M4B", "2026-03-01");
        let b3 = sample_book(3, "Alpha", "Asimov, Isaac", None, 1.0, None, "AZW3", "2025-12-31");

        // Title asc/desc
        assert_eq!(compare_books(&b3, &b1, SortColumn::Title, SortDir::Asc), std::cmp::Ordering::Less);
        assert_eq!(compare_books(&b3, &b1, SortColumn::Title, SortDir::Desc), std::cmp::Ordering::Greater);

        // Author asc
        assert_eq!(compare_books(&b3, &b1, SortColumn::Author, SortDir::Asc), std::cmp::Ordering::Less);

        // Series index ordering + empty series sorts last regardless of direction
        assert_eq!(compare_books(&b1, &b2, SortColumn::Series, SortDir::Asc), std::cmp::Ordering::Less);
        assert_eq!(compare_books(&b1, &b2, SortColumn::Series, SortDir::Desc), std::cmp::Ordering::Greater);
        assert_eq!(compare_books(&b1, &b3, SortColumn::Series, SortDir::Asc), std::cmp::Ordering::Less);
        assert_eq!(compare_books(&b1, &b3, SortColumn::Series, SortDir::Desc), std::cmp::Ordering::Less);

        // Rating asc/desc
        assert_eq!(compare_books(&b3, &b2, SortColumn::Rating, SortDir::Asc), std::cmp::Ordering::Less);
        assert_eq!(compare_books(&b1, &b2, SortColumn::Rating, SortDir::Desc), std::cmp::Ordering::Less);

        // Format asc
        assert_eq!(compare_books(&b3, &b1, SortColumn::Format, SortDir::Asc), std::cmp::Ordering::Less);

        // Modified desc
        assert_eq!(compare_books(&b2, &b1, SortColumn::Modified, SortDir::Desc), std::cmp::Ordering::Less);
    }

    #[test]
    fn shift_range_slice_handles_forward_reverse_and_missing_anchor() {
        let ids = vec![10, 20, 30, 40, 50];
        assert_eq!(compute_shift_range_ids(&ids, Some(20), 40), vec![20, 30, 40]);
        assert_eq!(compute_shift_range_ids(&ids, Some(40), 20), vec![20, 30, 40]);
        assert_eq!(compute_shift_range_ids(&ids, Some(30), 30), vec![30]);
        assert_eq!(compute_shift_range_ids(&ids, None, 20), vec![20]);
        assert_eq!(compute_shift_range_ids(&ids, Some(99), 20), vec![20]);
        assert_eq!(compute_shift_range_ids(&ids, Some(20), 99), vec![99]);
    }

    #[test]
    fn grid_navigation_cover_clamp_menu_clamp_and_filename_sanitize() {
        assert_eq!(step_grid_index(None, 0, 3, "ArrowRight"), None);
        assert_eq!(step_grid_index(None, 5, 3, "ArrowDown"), Some(0));
        assert_eq!(step_grid_index(Some(1), 8, 3, "ArrowDown"), Some(4));
        assert_eq!(step_grid_index(Some(6), 8, 3, "ArrowDown"), Some(7));
        assert_eq!(step_grid_index(Some(4), 8, 3, "ArrowUp"), Some(1));
        assert_eq!(step_grid_index(Some(1), 8, 3, "ArrowUp"), Some(0));
        assert_eq!(step_grid_index(Some(3), 8, 3, "End"), Some(7));
        assert_eq!(step_grid_index(Some(5), 8, 3, "Home"), Some(0));

        assert_eq!(clamp_cover_size_px(80), COVER_SIZE_MIN_PX);
        assert_eq!(clamp_cover_size_px(210), 210);
        assert_eq!(clamp_cover_size_px(400), COVER_SIZE_MAX_PX);

        assert_eq!(clamp_menu_position(999.0, 999.0, 220.0, 300.0, 800.0, 600.0), (572.0, 292.0));
        assert_eq!(clamp_menu_position(-20.0, -5.0, 220.0, 300.0, 800.0, 600.0), (8.0, 8.0));

        assert_eq!(sanitize_download_filename("Dune: Messiah?", "EPUB"), "Dune- Messiah-.epub");
        assert_eq!(sanitize_download_filename("   ", ".M4B"), "book.m4b");
    }

    #[test]
    fn book_cloth_palette_is_deterministic_and_covers_all_palettes() {
        let p1 = book_cloth_palette("Dune", "Frank Herbert");
        let p2 = book_cloth_palette("  dune ", "frank herbert");
        assert_eq!(p1, p2);
        assert!(CLOTH_PALETTES.contains(&p1));

        let mut seen = BTreeSet::new();
        let samples = [
            ("Dune", "Frank Herbert"),
            ("Foundation", "Isaac Asimov"),
            ("The Hobbit", "J.R.R. Tolkien"),
            ("Neuromancer", "William Gibson"),
            ("Hyperion", "Dan Simmons"),
            ("Solaris", "Stanislaw Lem"),
            ("Snow Crash", "Neal Stephenson"),
            ("Beloved", "Toni Morrison"),
            ("Kindred", "Octavia Butler"),
            ("Circe", "Madeline Miller"),
            ("Piranesi", "Susanna Clarke"),
            ("Gideon the Ninth", "Tamsyn Muir"),
            ("Babel", "R.F. Kuang"),
            ("Project Hail Mary", "Andy Weir"),
            ("The Left Hand of Darkness", "Ursula K. Le Guin"),
            ("A Wizard of Earthsea", "Ursula K. Le Guin"),
        ];
        for (title, author) in samples {
            let cls = book_cloth_palette(title, author);
            assert!(CLOTH_PALETTES.contains(&cls));
            seen.insert(cls);
        }
        assert_eq!(seen.len(), CLOTH_PALETTES.len());
    }

    #[test]
    fn virtual_shelf_matching_covers_all_builtins() {
        let epub = sample_book(1, "Dune", "Herbert", None, 0.0, Some(9), "EPUB", "2026-01-01");
        let audio = sample_book(2, "Foundation", "Asimov", None, 0.0, Some(6), "M4B", "2026-01-02");
        let mut narrated_epub = sample_book(3, "Solaris", "Lem", None, 0.0, None, "EPUB", "2026-01-03");
        narrated_epub.tags = vec!["SciFi".to_string(), "Narrated".to_string()];

        let mut progress = BTreeMap::new();
        progress.insert(
            1,
            ReadingProgressRecord {
                book_id: 1,
                chapter_index: 2,
                chapter_title: "Ch 3".to_string(),
                passage_idx: 4,
                percent: 42.0,
                eta_label: "2h left".to_string(),
                updated_at_ms: 1_700_000_000_000,
                finished: false,
            },
        );
        progress.insert(
            2,
            ReadingProgressRecord {
                book_id: 2,
                chapter_index: 10,
                chapter_title: "Epilogue".to_string(),
                passage_idx: 0,
                percent: 100.0,
                eta_label: String::new(),
                updated_at_ms: 1_700_000_005_000,
                finished: true,
            },
        );
        progress.insert(
            3,
            ReadingProgressRecord {
                book_id: 3,
                chapter_index: 0,
                chapter_title: "Intro".to_string(),
                passage_idx: 0,
                percent: 0.0,
                eta_label: String::new(),
                updated_at_ms: 1_700_000_001_000,
                finished: false,
            },
        );

        assert!(matches_virtual_shelf(&VirtualShelfKind::AllBooks, &epub, &progress));
        assert!(matches_virtual_shelf(&VirtualShelfKind::CurrentlyReading, &epub, &progress));
        assert!(!matches_virtual_shelf(&VirtualShelfKind::CurrentlyReading, &audio, &progress));
        assert!(!matches_virtual_shelf(&VirtualShelfKind::CurrentlyReading, &narrated_epub, &progress));

        assert!(matches_virtual_shelf(&VirtualShelfKind::Favorites, &epub, &progress));
        assert!(!matches_virtual_shelf(&VirtualShelfKind::Favorites, &audio, &progress));
        assert!(!matches_virtual_shelf(&VirtualShelfKind::Favorites, &narrated_epub, &progress));

        assert!(matches_virtual_shelf(&VirtualShelfKind::ToNarrate, &epub, &progress));
        assert!(!matches_virtual_shelf(&VirtualShelfKind::ToNarrate, &audio, &progress));
        assert!(!matches_virtual_shelf(&VirtualShelfKind::ToNarrate, &narrated_epub, &progress));

        assert!(!matches_virtual_shelf(&VirtualShelfKind::Finished, &epub, &progress));
        assert!(matches_virtual_shelf(&VirtualShelfKind::Finished, &audio, &progress));
        assert!(!matches_virtual_shelf(&VirtualShelfKind::Finished, &narrated_epub, &progress));

        assert!(matches_virtual_shelf(
            &VirtualShelfKind::Custom("shelf-1".to_string()),
            &narrated_epub,
            &progress
        ));
    }
}
