//! Full-featured Manga & Comic Reader component with Mihon UX parity.
//!
//! Features:
//! - Spread / Single / Continuous Horizontal / Webtoon Vertical layouts
//! - Solo cover, auto-solo landscape double spreads, RTL `[right, left]` order, split wide pages
//! - Auto-Webtoon hint switching (respecting per-book override)
//! - Auto crop borders (`?crop=1`, paused in Webtoon unless explicitly re-enabled)
//! - Color filter tint overlay (`rgba` + CSS `mix-blend-mode`), brightness, grayscale, invert
//! - Background color (`Black`/`Gray`/`White`) + full E-Ink Crisp compatibility
//! - 5 Mihon tap zone presets + invert + translucent labeled overlay guide
//! - Volume keys + invert + full keyboard navigation (`ArrowLeft`/`ArrowRight`/`Space`/`f`/`g`/`r`/`Escape`)
//! - Double-click zoom (`100% ↔ 200%`), zoom start position, `50%..=300%` slider
//! - Incognito mode badge (skips reading position persistence and `post_chapter_state`)
//! - 3-page lookahead prefetch, filmstrip thumbnail scrubber (`?thumb=1`), `ComicInfo` drawer
//! - Mihon-style chapter transition cards and final-page mark-read action
//! - Global + per-book `localStorage` override persistence

use js_sys::{Function, Reflect};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::use_navigate;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::KeyboardEvent;

use crate::api_types::{
    ChapterStateRequestDto, ComicInfoDto, ComicManifestDto, ComicPageDto, ComicSeriesNavDto,
};
use crate::components::comic_model::{
    COMIC_ZOOM_MAX, COMIC_ZOOM_MIN, ComicBackground, ComicColorBlendMode, ComicColorFilter,
    ComicFitMode, ComicPageSlot, ComicPageSpec, ComicReaderPrefs, ComicReadingMode,
    ComicTapAction, ComicTapZonePreset, ComicZoomStart, KEY_COMIC_PREFS_GLOBAL, clamp_comic_zoom,
    classify_comic_tap_zone, comic_book_prefs_key, compute_comic_spreads, default_mode_for_comic,
    expand_split_wide_pages, preload_page_indices, spread_index_for_page, spread_visual_order,
    step_spread,
};
use crate::state::{
    AppState, ReadingProgressRecord, ToastKind, load_storage, remove_storage, save_storage,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ComicTransitionCard {
    NextChapter,
    PrevChapter,
}

fn comic_last_page_key(book_id: i64) -> String {
    format!("genesis_comic_last_page_{book_id}")
}

fn load_comic_prefs_for_book(book_id: i64, is_manga_hint: bool) -> (ComicReaderPrefs, bool) {
    let book_key = comic_book_prefs_key(book_id);
    if let Some(raw) = load_storage(&book_key)
        && let Ok(mut p) = serde_json::from_str::<ComicReaderPrefs>(&raw)
    {
        p.per_book_override = true;
        return (p.sanitized(), true);
    }

    let mut prefs = if let Some(raw) = load_storage(KEY_COMIC_PREFS_GLOBAL)
        && let Ok(p) = serde_json::from_str::<ComicReaderPrefs>(&raw)
    {
        p.sanitized()
    } else {
        let width = window_inner_width();
        ComicReaderPrefs {
            mode: default_mode_for_comic(is_manga_hint, width),
            ..ComicReaderPrefs::default()
        }
    };
    prefs.per_book_override = false;
    if let Some(saved_pg) = load_storage(&comic_last_page_key(book_id))
        && let Ok(idx) = saved_pg.trim().parse::<usize>()
    {
        prefs.last_page = idx;
    }
    (prefs, false)
}

fn save_comic_prefs(book_id: i64, prefs: &ComicReaderPrefs) {
    if prefs.incognito {
        return;
    }
    let clean = prefs.clone().sanitized();
    if let Ok(raw) = serde_json::to_string(&clean) {
        if clean.per_book_override {
            save_storage(&comic_book_prefs_key(book_id), &raw);
        } else {
            save_storage(KEY_COMIC_PREFS_GLOBAL, &raw);
        }
    }
}

fn save_comic_last_page(book_id: i64, page: usize, incognito: bool) {
    if incognito {
        return;
    }
    save_storage(&comic_last_page_key(book_id), &page.to_string());
}

fn window_inner_width() -> f64 {
    web_sys::window()
        .and_then(|w| w.inner_width().ok())
        .and_then(|v| v.as_f64())
        .unwrap_or(1280.0)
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

fn is_interactive_target(ev: &web_sys::Event) -> bool {
    let Some(target) = ev.target() else {
        return false;
    };
    let Some(el) = target.dyn_ref::<web_sys::Element>() else {
        return false;
    };
    if let Ok(Some(_)) =
        el.closest("button, a, input, select, textarea, label, [role=\"dialog\"], .comic-settings-sheet, .comic-info-drawer, .comic-scrubber-bar, .comic-transition-card, .comic-hud-top, .comic-hud-bottom")
    {
        return true;
    }
    false
}

fn is_editable_active_element() -> bool {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return false;
    };
    let Some(active) = doc.active_element() else {
        return false;
    };
    let tag = active.tag_name().to_ascii_uppercase();
    if matches!(tag.as_str(), "INPUT" | "TEXTAREA" | "SELECT") {
        return true;
    }
    active
        .get_attribute("contenteditable")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v.is_empty())
}

fn parse_hex_color(hex: &str) -> Option<(u8, u8, u8)> {
    let h = hex.trim().trim_start_matches('#');
    if h.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()?;
    let g = u8::from_str_radix(&h[2..4], 16).ok()?;
    let b = u8::from_str_radix(&h[4..6], 16).ok()?;
    Some((r, g, b))
}

fn format_hex_color(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn page_spec_from_dto(p: &ComicPageDto) -> ComicPageSpec {
    let is_double = p.is_landscape
        || p.page_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("DoublePage"));
    ComicPageSpec {
        index: p.index,
        width: p.width,
        height: p.height,
        is_double_page: is_double,
    }
}

fn cycle_reading_mode(mode: ComicReadingMode) -> ComicReadingMode {
    let idx = ComicReadingMode::ALL
        .iter()
        .position(|&m| m == mode)
        .unwrap_or(0);
    ComicReadingMode::ALL[(idx + 1) % ComicReadingMode::ALL.len()]
}

#[component]
fn TapZoneGuideOverlay(preset: ComicTapZonePreset, is_rtl: bool, inverted: bool) -> impl IntoView {
    let flip = is_rtl ^ inverted;
    let label_for = move |action: ComicTapAction| -> &'static str {
        let resolved = if flip {
            match action {
                ComicTapAction::PrevPage => ComicTapAction::NextPage,
                ComicTapAction::NextPage => ComicTapAction::PrevPage,
                ComicTapAction::ToggleHud => ComicTapAction::ToggleHud,
            }
        } else {
            action
        };
        match resolved {
            ComicTapAction::PrevPage => "PREV",
            ComicTapAction::NextPage => "NEXT",
            ComicTapAction::ToggleHud => "MENU",
        }
    };
    let cls_for = move |action: ComicTapAction| -> &'static str {
        let resolved = if flip {
            match action {
                ComicTapAction::PrevPage => ComicTapAction::NextPage,
                ComicTapAction::NextPage => ComicTapAction::PrevPage,
                ComicTapAction::ToggleHud => ComicTapAction::ToggleHud,
            }
        } else {
            action
        };
        match resolved {
            ComicTapAction::PrevPage => "comic-tap-cell comic-tap-prev",
            ComicTapAction::NextPage => "comic-tap-cell comic-tap-next",
            ComicTapAction::ToggleHud => "comic-tap-cell comic-tap-menu",
        }
    };

    match preset {
        ComicTapZonePreset::LShaped => view! {
            <div class="comic-tap-overlay comic-tap-grid-3x3" aria-hidden="true">
                <div class=cls_for(ComicTapAction::PrevPage) style="grid-column:1/4;grid-row:1/2;">
                    <span>{label_for(ComicTapAction::PrevPage)}</span>
                </div>
                <div class=cls_for(ComicTapAction::PrevPage) style="grid-column:1/2;grid-row:2/3;">
                    <span>{label_for(ComicTapAction::PrevPage)}</span>
                </div>
                <div class=cls_for(ComicTapAction::ToggleHud) style="grid-column:2/3;grid-row:2/3;">
                    <span>{label_for(ComicTapAction::ToggleHud)}</span>
                </div>
                <div class=cls_for(ComicTapAction::NextPage) style="grid-column:3/4;grid-row:2/3;">
                    <span>{label_for(ComicTapAction::NextPage)}</span>
                </div>
                <div class=cls_for(ComicTapAction::NextPage) style="grid-column:1/4;grid-row:3/4;">
                    <span>{label_for(ComicTapAction::NextPage)}</span>
                </div>
            </div>
        }
        .into_any(),
        ComicTapZonePreset::Kindle => view! {
            <div class="comic-tap-overlay comic-tap-grid-3x3" aria-hidden="true">
                <div class=cls_for(ComicTapAction::ToggleHud) style="grid-column:1/4;grid-row:1/2;">
                    <span>{label_for(ComicTapAction::ToggleHud)}</span>
                </div>
                <div class=cls_for(ComicTapAction::PrevPage) style="grid-column:1/2;grid-row:2/4;">
                    <span>{label_for(ComicTapAction::PrevPage)}</span>
                </div>
                <div class=cls_for(ComicTapAction::NextPage) style="grid-column:2/4;grid-row:2/4;">
                    <span>{label_for(ComicTapAction::NextPage)}</span>
                </div>
            </div>
        }
        .into_any(),
        ComicTapZonePreset::Edge => view! {
            <div class="comic-tap-overlay comic-tap-grid-edge" aria-hidden="true">
                <div class=cls_for(ComicTapAction::PrevPage) style="grid-column:1/2;grid-row:1/3;">
                    <span>{label_for(ComicTapAction::PrevPage)}</span>
                </div>
                <div class=cls_for(ComicTapAction::ToggleHud) style="grid-column:2/3;grid-row:1/2;">
                    <span>{label_for(ComicTapAction::ToggleHud)}</span>
                </div>
                <div class=cls_for(ComicTapAction::NextPage) style="grid-column:3/4;grid-row:1/3;">
                    <span>{label_for(ComicTapAction::NextPage)}</span>
                </div>
                <div class=cls_for(ComicTapAction::NextPage) style="grid-column:2/3;grid-row:2/3;">
                    <span>{label_for(ComicTapAction::NextPage)}</span>
                </div>
            </div>
        }
        .into_any(),
        ComicTapZonePreset::RightAndLeft => view! {
            <div class="comic-tap-overlay comic-tap-grid-3x1" aria-hidden="true">
                <div class=cls_for(ComicTapAction::PrevPage)>
                    <span>{label_for(ComicTapAction::PrevPage)}</span>
                </div>
                <div class=cls_for(ComicTapAction::ToggleHud)>
                    <span>{label_for(ComicTapAction::ToggleHud)}</span>
                </div>
                <div class=cls_for(ComicTapAction::NextPage)>
                    <span>{label_for(ComicTapAction::NextPage)}</span>
                </div>
            </div>
        }
        .into_any(),
        ComicTapZonePreset::Disabled => view! {
            <div class="comic-tap-overlay comic-tap-grid-1x1" aria-hidden="true">
                <div class="comic-tap-cell comic-tap-menu">
                    <span>"TAP ZONES DISABLED (MENU)"</span>
                </div>
            </div>
        }
        .into_any(),
    }
}

#[component]
fn ComicInfoRow(label: &'static str, value: Option<String>) -> impl IntoView {
    let val = value.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let has_val = val.is_some();
    let val_text = StoredValue::new(val.unwrap_or_default());
    view! {
        <Show when=move || has_val>
            <div class="comic-info-row">
                <span class="comic-info-label">{label}</span>
                <span class="comic-info-value">{move || val_text.get_value()}</span>
            </div>
        </Show>
    }
}

/// Full-featured Manga & Comic Reader component with Mihon UX parity.
#[component]
pub fn ComicReader(
    book_id: i64,
    #[prop(into)] book_title: String,
    #[prop(into)] format: String,
    #[prop(optional)] on_close: Option<Callback<()>>,
    #[prop(optional)] on_navigate_book: Option<Callback<i64>>,
) -> impl IntoView {
    let state = expect_context::<AppState>();
    let navigate_sv = StoredValue::new_local(use_navigate());
    let title_stored = StoredValue::new(book_title);
    let format_stored = StoredValue::new(format);

    let (init_prefs, init_override) = load_comic_prefs_for_book(book_id, true);
    let prefs = RwSignal::new(init_prefs);
    let has_book_override = RwSignal::new(init_override);
    let webtoon_crop_override = RwSignal::new(false);

    let manifest = RwSignal::new(None::<ComicManifestDto>);
    let loading = RwSignal::new(true);
    let error_msg = RwSignal::new(None::<String>);

    let current_page = RwSignal::new(prefs.get_untracked().last_page);
    let current_slot_idx = RwSignal::new(0usize);
    let hud_visible = RwSignal::new(true);
    let settings_open = RwSignal::new(false);
    let scrubber_open = RwSignal::new(false);
    let info_open = RwSignal::new(false);
    let transition_card = RwSignal::new(None::<ComicTransitionCard>);
    let mark_read_busy = RwSignal::new(false);
    let chapter_marked_read = RwSignal::new(false);
    let last_synced_page = RwSignal::new(None::<usize>);

    let viewport_ref = NodeRef::<leptos::html::Div>::new();

    let close_reader = move || {
        if let Some(cb) = on_close {
            cb.run(());
        } else {
            navigate_sv.with_value(|nav| nav("/library", Default::default()));
        }
    };

    let open_book_id = move |target_id: i64| {
        if let Some(cb) = on_navigate_book {
            cb.run(target_id);
        } else {
            navigate_sv.with_value(|nav| nav(&format!("/read/{target_id}"), Default::default()));
        }
    };

    // Fetch comic manifest for `book_id`.
    Effect::new(move |_| {
        let client = state.client();
        loading.set(true);
        error_msg.set(None);
        transition_card.set(None);
        chapter_marked_read.set(false);
        spawn_local(async move {
            match client.comic_manifest(book_id).await {
                Ok(m) => {
                    let is_manga_hint = m.reading_direction.eq_ignore_ascii_case("rtl")
                        || m.comic_info
                            .as_ref()
                            .and_then(|ci| ci.manga.as_deref())
                            .is_some_and(|v| {
                                v.eq_ignore_ascii_case("yes")
                                    || v.eq_ignore_ascii_case("yesandrighttoleft")
                            });
                    let (mut loaded_prefs, is_override) =
                        load_comic_prefs_for_book(book_id, is_manga_hint);
                    has_book_override.set(is_override);

                    // Auto-Webtoon hint switch when user hasn't overridden per-book.
                    if loaded_prefs.auto_webtoon && m.is_webtoon_hint && !is_override {
                        loaded_prefs.mode = ComicReadingMode::WebtoonVertical;
                    }

                    let max_page = m.page_count.saturating_sub(1);
                    let start_page = loaded_prefs.last_page.min(max_page);
                    loaded_prefs.last_page = start_page;
                    current_page.set(start_page);
                    prefs.set(loaded_prefs);
                    manifest.set(Some(m));
                    loading.set(false);
                }
                Err(err) => {
                    error_msg.set(Some(format!("Failed to load comic manifest: {err}")));
                    loading.set(false);
                }
            }
        });
    });

    // Persist preferences whenever updated (respecting incognito!).
    Effect::new(move |_| {
        let p = prefs.get();
        if !loading.get_untracked() {
            save_comic_prefs(book_id, &p);
        }
    });

    let page_specs = Memo::new(move |_| {
        manifest
            .get()
            .map(|m| m.pages.iter().map(page_spec_from_dto).collect::<Vec<_>>())
            .unwrap_or_default()
    });

    let page_count = Memo::new(move |_| {
        manifest
            .get()
            .map(|m| m.page_count.max(m.pages.len()))
            .unwrap_or(0)
    });

    let effective_mode = Memo::new(move |_| prefs.get().mode);
    let is_rtl = Memo::new(move |_| {
        let mode = effective_mode.get();
        if mode.is_rtl() {
            true
        } else if mode.is_webtoon() || mode.is_continuous_horizontal() {
            manifest
                .get()
                .is_some_and(|m| m.reading_direction.eq_ignore_ascii_case("rtl"))
        } else {
            false
        }
    });

    let effective_crop = Memo::new(move |_| {
        let p = prefs.get();
        p.crop_borders && (!p.mode.is_webtoon() || webtoon_crop_override.get())
    });

    let spreads = Memo::new(move |_| {
        let specs = page_specs.get();
        let p = prefs.get();
        compute_comic_spreads(&specs, p.mode, p.solo_cover)
    });

    let split_slots = Memo::new(move |_| {
        let specs = page_specs.get();
        let p = prefs.get();
        expand_split_wide_pages(&specs, p.split_wide_pages && !p.mode.is_webtoon(), is_rtl.get())
    });

    let using_split_slots = Memo::new(move |_| {
        let p = prefs.get();
        p.split_wide_pages && !p.mode.is_webtoon()
    });

    let active_spread = Memo::new(move |_| {
        let sp = spreads.get();
        if sp.is_empty() {
            return None;
        }
        let idx = spread_index_for_page(&sp, current_page.get());
        sp.get(idx).cloned()
    });

    let active_slot = Memo::new(move |_| {
        let slots = split_slots.get();
        if slots.is_empty() {
            return None;
        }
        let idx = current_slot_idx.get().min(slots.len() - 1);
        slots.get(idx).copied()
    });

    let series_nav = Memo::new(move |_| {
        manifest.get().and_then(|m| m.series_nav)
    });

    let comic_info = Memo::new(move |_| {
        manifest.get().and_then(|m| m.comic_info)
    });

    // Keep `current_slot_idx` aligned when switching `split_wide_pages` on or changing page externally.
    Effect::new(move |_| {
        if using_split_slots.get() {
            let slots = split_slots.get();
            let pg = current_page.get();
            if let Some(pos) = slots.iter().position(|s| s.page_index == pg)
                && slots
                    .get(current_slot_idx.get_untracked())
                    .is_none_or(|s| s.page_index != pg)
            {
                current_slot_idx.set(pos);
            }
        }
    });

    // Persist local progress + server chapter-state (strictly SKIPPED when incognito!).
    Effect::new(move |_| {
        let pg = current_page.get();
        let total = page_count.get();
        let p = prefs.get();
        if loading.get() || total == 0 || p.incognito {
            return;
        }
        save_comic_last_page(book_id, pg, false);
        let pct = ((pg + 1) as f64 / total as f64 * 100.0).clamp(0.0, 100.0);
        state.record_reading_progress(ReadingProgressRecord {
            book_id,
            chapter_index: pg,
            chapter_title: format!("Page {} / {}", pg + 1, total),
            passage_idx: pg,
            percent: pct,
            eta_label: format!("{} / {}", pg + 1, total),
            updated_at_ms: js_sys::Date::now() as i64,
            finished: pg + 1 >= total,
        });
        if last_synced_page.get_untracked() != Some(pg) {
            last_synced_page.set(Some(pg));
            let client = state.client();
            let req = ChapterStateRequestDto {
                is_read: if pg + 1 >= total { Some(true) } else { None },
                last_page_read: Some(pg),
                total_pages: Some(total),
                incognito: false,
                ..Default::default()
            };
            spawn_local(async move {
                let _ = client.post_chapter_state(book_id, &req).await;
            });
        }
    });

    let jump_to_page = move |target: usize| {
        let total = page_count.get_untracked();
        if total == 0 {
            return;
        }
        let clamped = target.min(total - 1);
        transition_card.set(None);
        current_page.set(clamped);
        prefs.update(|p| p.last_page = clamped);
        if using_split_slots.get_untracked() {
            let slots = split_slots.get_untracked();
            if let Some(pos) = slots.iter().position(|s| s.page_index == clamped) {
                current_slot_idx.set(pos);
            }
        }
    };

    let step_page = move |delta: i32| {
        let total = page_count.get_untracked();
        if total == 0 {
            return;
        }
        let nav = series_nav.get_untracked();
        if using_split_slots.get_untracked() {
            let slots = split_slots.get_untracked();
            if slots.is_empty() {
                return;
            }
            let cur = current_slot_idx.get_untracked() as i64;
            let max_idx = (slots.len() - 1) as i64;
            let raw_next = cur.saturating_add(i64::from(delta));
            if raw_next > max_idx {
                if nav.as_ref().and_then(|n| n.next_book_id).is_some() {
                    transition_card.set(Some(ComicTransitionCard::NextChapter));
                }
                return;
            }
            if raw_next < 0 {
                if nav.as_ref().and_then(|n| n.prev_book_id).is_some() {
                    transition_card.set(Some(ComicTransitionCard::PrevChapter));
                }
                return;
            }
            transition_card.set(None);
            let next_idx = raw_next as usize;
            current_slot_idx.set(next_idx);
            let pg = slots[next_idx].page_index;
            current_page.set(pg);
            prefs.update(|p| p.last_page = pg);
            return;
        }

        let sp = spreads.get_untracked();
        if sp.is_empty() {
            return;
        }
        let cur_sp_idx = spread_index_for_page(&sp, current_page.get_untracked()) as i64;
        let max_sp_idx = (sp.len() - 1) as i64;
        let raw_next_sp = cur_sp_idx.saturating_add(i64::from(delta));
        if raw_next_sp > max_sp_idx {
            if nav.as_ref().and_then(|n| n.next_book_id).is_some() {
                transition_card.set(Some(ComicTransitionCard::NextChapter));
            }
            return;
        }
        if raw_next_sp < 0 {
            if nav.as_ref().and_then(|n| n.prev_book_id).is_some() {
                transition_card.set(Some(ComicTransitionCard::PrevChapter));
            }
            return;
        }
        transition_card.set(None);
        let next_pg = step_spread(&sp, current_page.get_untracked(), delta);
        current_page.set(next_pg);
        prefs.update(|p| p.last_page = next_pg);
    };

    let mark_chapter_read = move |_| {
        if prefs.get_untracked().incognito || mark_read_busy.get_untracked() {
            return;
        }
        let total = page_count.get_untracked();
        let last_idx = total.saturating_sub(1);
        let client = state.client();
        mark_read_busy.set(true);
        spawn_local(async move {
            let req = ChapterStateRequestDto {
                is_read: Some(true),
                last_page_read: Some(last_idx),
                total_pages: Some(total),
                incognito: false,
                ..Default::default()
            };
            match client.post_chapter_state(book_id, &req).await {
                Ok(_) => {
                    chapter_marked_read.set(true);
                    state.push_toast("Marked chapter as read", ToastKind::Ok);
                }
                Err(e) => {
                    state.push_toast(format!("Failed to mark read: {e}"), ToastKind::Error);
                }
            }
            mark_read_busy.set(false);
        });
    };

    let toggle_double_zoom = move || {
        prefs.update(|p| {
            p.zoom_pct = if p.zoom_pct <= 105 { 200 } else { 100 };
        });
    };

    let reset_prefs = move || {
        if has_book_override.get_untracked() {
            remove_storage(&comic_book_prefs_key(book_id));
            has_book_override.set(false);
            let is_manga_hint = manifest
                .get_untracked()
                .is_some_and(|m| m.reading_direction.eq_ignore_ascii_case("rtl"));
            let (global_p, _) = load_comic_prefs_for_book(book_id, is_manga_hint);
            prefs.set(global_p);
            state.push_toast("Cleared per-book comic override", ToastKind::Info);
        } else {
            remove_storage(KEY_COMIC_PREFS_GLOBAL);
            let is_manga_hint = manifest
                .get_untracked()
                .is_some_and(|m| m.reading_direction.eq_ignore_ascii_case("rtl"));
            let fresh = ComicReaderPrefs {
                mode: default_mode_for_comic(is_manga_hint, window_inner_width()),
                last_page: current_page.get_untracked(),
                ..ComicReaderPrefs::default()
            };
            prefs.set(fresh);
            state.push_toast("Comic reader settings reset to defaults", ToastKind::Info);
        }
    };

    // Global keyboard & hardware volume key navigation.
    let key_listener = window_event_listener(leptos::ev::keydown, move |ev: KeyboardEvent| {
        if is_editable_active_element() {
            return;
        }
        let key = ev.key();
        match key.as_str() {
            "Escape" => {
                if transition_card.get_untracked().is_some() {
                    ev.prevent_default();
                    transition_card.set(None);
                } else if settings_open.get_untracked() {
                    ev.prevent_default();
                    settings_open.set(false);
                } else if info_open.get_untracked() {
                    ev.prevent_default();
                    info_open.set(false);
                } else if scrubber_open.get_untracked() {
                    ev.prevent_default();
                    scrubber_open.set(false);
                } else {
                    ev.prevent_default();
                    close_reader();
                }
            }
            "ArrowLeft" => {
                ev.prevent_default();
                let delta = if is_rtl.get_untracked() { 1 } else { -1 };
                step_page(delta);
            }
            "ArrowRight" => {
                ev.prevent_default();
                let delta = if is_rtl.get_untracked() { -1 } else { 1 };
                step_page(delta);
            }
            " " => {
                ev.prevent_default();
                let delta = if ev.shift_key() { -1 } else { 1 };
                step_page(delta);
            }
            "AudioVolumeUp" => {
                ev.prevent_default();
                let delta = if prefs.get_untracked().invert_volume_keys {
                    1
                } else {
                    -1
                };
                step_page(delta);
            }
            "AudioVolumeDown" => {
                ev.prevent_default();
                let delta = if prefs.get_untracked().invert_volume_keys {
                    -1
                } else {
                    1
                };
                step_page(delta);
            }
            "f" | "F" => {
                if !ev.ctrl_key() && !ev.meta_key() {
                    ev.prevent_default();
                    hud_visible.update(|v| *v = !*v);
                }
            }
            "g" | "G" => {
                if !ev.ctrl_key() && !ev.meta_key() {
                    ev.prevent_default();
                    scrubber_open.update(|v| *v = !*v);
                }
            }
            "r" | "R" => {
                if !ev.ctrl_key() && !ev.meta_key() {
                    ev.prevent_default();
                    prefs.update(|p| p.mode = cycle_reading_mode(p.mode));
                }
            }
            _ => {}
        }
    });
    on_cleanup(move || key_listener.remove());

    let fit_class = Memo::new(move |_| match prefs.get().fit {
        ComicFitMode::FitScreen => "comic-fit-screen",
        ComicFitMode::FitWidth => "comic-fit-width",
        ComicFitMode::FitHeight => "comic-fit-height",
        ComicFitMode::Original => "comic-fit-original",
        ComicFitMode::SmartFit => "comic-fit-smart",
    });

    let stage_style = move || {
        let p = prefs.get();
        let bg = p.background.as_css_color();
        format!("--comic-bg: {bg};")
    };

    let image_filter_style = Memo::new(move |_| {
        let filter = prefs.get().color_filter.css_image_filter();
        if filter == "none" {
            String::new()
        } else {
            format!("filter: {filter};")
        }
    });

    let zoom_transform_style = Memo::new(move |_| {
        let p = prefs.get();
        let scale = f64::from(clamp_comic_zoom(p.zoom_pct)) / 100.0;
        let origin = p.zoom_start.as_css_origin(is_rtl.get());
        if (scale - 1.0).abs() < 0.001 {
            format!("transform-origin: {origin};")
        } else {
            format!("transform: scale({scale:.3}); transform-origin: {origin};")
        }
    });

    let prefetch_urls = Memo::new(move |_| {
        let total = page_count.get();
        let crop = effective_crop.get();
        let client = state.client();
        preload_page_indices(total, current_page.get(), 3)
            .into_iter()
            .map(|idx| client.comic_page_url(book_id, idx, false, crop, None))
            .collect::<Vec<_>>()
    });

    let on_viewport_click = move |ev: web_sys::MouseEvent| {
        if is_interactive_target(ev.as_ref()) {
            return;
        }
        let Some(el) = viewport_ref.get_untracked() else {
            return;
        };
        let (left, top, width, height) = element_rect_bounds(el.as_ref());
        let x_frac = if width > 0.0 {
            (ev.client_x() as f64 - left) / width
        } else {
            f64::NAN
        };
        let y_frac = if height > 0.0 {
            (ev.client_y() as f64 - top) / height
        } else {
            f64::NAN
        };
        let p = prefs.get_untracked();
        match classify_comic_tap_zone(
            p.tap_zone_preset,
            x_frac,
            y_frac,
            is_rtl.get_untracked(),
            p.invert_tap_zones,
        ) {
            ComicTapAction::PrevPage => step_page(-1),
            ComicTapAction::NextPage => step_page(1),
            ComicTapAction::ToggleHud => hud_visible.update(|v| *v = !*v),
        }
    };

    let is_on_final_page = Memo::new(move |_| {
        let total = page_count.get();
        total > 0 && current_page.get() + 1 >= total
    });

    let render_page_img = move |idx: usize, split: Option<&'static str>, alt_label: String| {
        let crop = effective_crop.get();
        let src = state.client().comic_page_url(book_id, idx, false, crop, split);
        let filter_css = image_filter_style.get();
        let cls = format!("comic-page-img {}", fit_class.get());
        view! {
            <img
                class=cls
                src=src
                alt=alt_label
                style=filter_css
                loading="eager"
                decoding="async"
                draggable="false"
            />
        }
    };

    let render_info_drawer = move |info: ComicInfoDto| {
        view! {
            <aside class="comic-info-drawer" role="dialog" aria-label="ComicInfo metadata">
                <div class="comic-drawer-header">
                    <h3>"ComicInfo Metadata"</h3>
                    <button
                        type="button"
                        class="btn btn-sm"
                        aria-label="Close ComicInfo drawer"
                        on:click=move |_| info_open.set(false)
                    >"✕"</button>
                </div>
                <div class="comic-info-body">
                    <ComicInfoRow label="Title" value=info.title />
                    <ComicInfoRow label="Series" value=info.series />
                    <ComicInfoRow label="Number" value=info.number />
                    <ComicInfoRow label="Volume" value=info.volume.map(|v| v.to_string()) />
                    <ComicInfoRow label="Writer" value=info.writer />
                    <ComicInfoRow label="Penciller" value=info.penciller />
                    <ComicInfoRow label="Inker" value=info.inker />
                    <ComicInfoRow label="Colorist" value=info.colorist />
                    <ComicInfoRow label="Letterer" value=info.letterer />
                    <ComicInfoRow label="Cover Artist" value=info.cover_artist />
                    <ComicInfoRow label="Editor" value=info.editor />
                    <ComicInfoRow label="Translator" value=info.translator />
                    <ComicInfoRow label="Publisher" value=info.publisher />
                    <ComicInfoRow label="Imprint" value=info.imprint />
                    <ComicInfoRow label="Genre" value=info.genre />
                    <ComicInfoRow label="Tags" value=info.tags />
                    <ComicInfoRow label="Age Rating" value=info.age_rating />
                    <ComicInfoRow label="Language" value=info.language_iso />
                    <ComicInfoRow label="Manga" value=info.manga />
                    <ComicInfoRow label="Format" value=info.format />
                    <ComicInfoRow label="Story Arc" value=info.story_arc />
                    <ComicInfoRow label="Characters" value=info.characters />
                    <ComicInfoRow label="Teams" value=info.teams />
                    <ComicInfoRow label="Locations" value=info.locations />
                    <ComicInfoRow label="Summary" value=info.summary />
                    <ComicInfoRow label="Notes" value=info.notes />
                </div>
            </aside>
        }
    };

    view! {
        <div
            class=move || {
                let mut cls = String::from("comic-reader-stage");
                if prefs.get().incognito {
                    cls.push_str(" comic-incognito");
                }
                if !hud_visible.get() {
                    cls.push_str(" comic-hud-hidden");
                }
                cls
            }
            style=stage_style
        >
            // ---- Top HUD Bar ----
            <Show when=move || hud_visible.get()>
                <header class="comic-hud-top" role="toolbar" aria-label="Comic reader controls">
                    <div class="comic-hud-left">
                        <button
                            type="button"
                            class="btn btn-sm"
                            aria-label="Back to library"
                            on:click=move |_| close_reader()
                        >"← Back"</button>
                        <div class="comic-hud-titles">
                            <strong class="comic-hud-title">{title_stored.get_value()}</strong>
                            <span class="badge comic-format-badge">{format_stored.get_value()}</span>
                            <Show when=move || prefs.get().incognito>
                                <span class="badge comic-incognito-badge" role="status">
                                    "Incognito"
                                </span>
                            </Show>
                        </div>
                    </div>
                    <div class="comic-hud-right">
                        <button
                            type="button"
                            class="btn btn-sm"
                            class:active=move || prefs.get().incognito
                            aria-pressed=move || prefs.get().incognito.to_string()
                            title="Incognito mode: pause history and reading progress sync"
                            on:click=move |_| prefs.update(|p| p.incognito = !p.incognito)
                        >"🕶 Incognito"</button>
                        <button
                            type="button"
                            class="btn btn-sm"
                            class:active=move || scrubber_open.get()
                            aria-pressed=move || scrubber_open.get().to_string()
                            title="Thumbnail filmstrip (g)"
                            on:click=move |_| scrubber_open.update(|v| *v = !*v)
                        >"▦ Pages"</button>
                        <Show when=move || comic_info.get().is_some()>
                            <button
                                type="button"
                                class="btn btn-sm"
                                class:active=move || info_open.get()
                                aria-pressed=move || info_open.get().to_string()
                                on:click=move |_| {
                                    settings_open.set(false);
                                    info_open.update(|v| *v = !*v);
                                }
                            >"ℹ Info"</button>
                        </Show>
                        <button
                            type="button"
                            class="btn btn-sm"
                            class:active=move || settings_open.get()
                            aria-pressed=move || settings_open.get().to_string()
                            aria-label="Comic reader settings"
                            on:click=move |_| {
                                info_open.set(false);
                                settings_open.update(|v| *v = !*v);
                            }
                        >"⚙ Settings"</button>
                    </div>
                </header>
            </Show>

            // ---- Main Reader Viewport ----
            <div
                class=move || {
                    let mode = effective_mode.get();
                    if mode.is_webtoon() {
                        "comic-viewport comic-viewport-webtoon"
                    } else if mode.is_continuous_horizontal() {
                        "comic-viewport comic-viewport-horizontal"
                    } else {
                        "comic-viewport comic-viewport-paged"
                    }
                }
                node_ref=viewport_ref
                on:click=on_viewport_click
                on:dblclick=move |_| toggle_double_zoom()
            >
                <Show when=move || loading.get()>
                    <div class="comic-status-card">"Loading comic pages…"</div>
                </Show>

                <Show when=move || error_msg.get().is_some()>
                    <div class="comic-status-card comic-error-card" role="alert">
                        <strong>{move || error_msg.get().unwrap_or_default()}</strong>
                        <button type="button" class="btn btn-sm mt-1" on:click=move |_| close_reader()>
                            "Return to Library"
                        </button>
                    </div>
                </Show>

                <Show when=move || !loading.get() && error_msg.get().is_none()>
                    {move || {
                        let p = prefs.get();
                        let mode = p.mode;
                        let total = page_count.get();
                        if total == 0 {
                            return view! {
                                <div class="comic-status-card">"No readable pages found in this archive."</div>
                            }
                            .into_any();
                        }

                        if mode.is_webtoon() {
                            let pad = p.webtoon_padding_pct.min(25);
                            let webtoon_style = format!(
                                "padding-left: {pad}%; padding-right: {pad}%; {}",
                                zoom_transform_style.get()
                            );
                            let cls = if p.webtoon_gaps {
                                "comic-webtoon-column comic-webtoon-gaps"
                            } else {
                                "comic-webtoon-column"
                            };
                            let indices: Vec<usize> = (0..total).collect();
                            return view! {
                                <div class=cls style=webtoon_style>
                                    {indices
                                        .into_iter()
                                        .map(|idx| {
                                            view! {
                                                <div
                                                    class="comic-webtoon-page"
                                                    on:click=move |_| {
                                                        current_page.set(idx);
                                                        prefs.update(|pr| pr.last_page = idx);
                                                    }
                                                >
                                                    {render_page_img(idx, None, format!("Page {}", idx + 1))}
                                                </div>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                            }
                            .into_any();
                        }

                        if mode.is_continuous_horizontal() {
                            let dir = if is_rtl.get() { "rtl" } else { "ltr" };
                            let strip_style = zoom_transform_style.get();
                            let slots = split_slots.get();
                            return view! {
                                <div class="comic-horizontal-strip" dir=dir style=strip_style>
                                    {slots
                                        .into_iter()
                                        .map(|slot: ComicPageSlot| {
                                            let half = slot.split.map(|h| h.as_query_value());
                                            view! {
                                                <div
                                                    class="comic-horizontal-item"
                                                    on:click=move |_| {
                                                        current_page.set(slot.page_index);
                                                        prefs.update(|pr| pr.last_page = slot.page_index);
                                                    }
                                                >
                                                    {render_page_img(
                                                        slot.page_index,
                                                        half,
                                                        format!("Page {}", slot.page_index + 1),
                                                    )}
                                                </div>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                            }
                            .into_any();
                        }

                        // Paged mode: split wide slot OR spread visual pair/single.
                        let stage_transform = zoom_transform_style.get();
                        if using_split_slots.get() {
                            let Some(slot) = active_slot.get() else {
                                return view! { <div class="comic-status-card">"Empty page slot."</div> }.into_any();
                            };
                            let half = slot.split.map(|h| h.as_query_value());
                            let half_label = match half {
                                Some("left") => " (Left half)",
                                Some("right") => " (Right half)",
                                _ => "",
                            };
                            return view! {
                                <div class="comic-spread-container" style=stage_transform>
                                    {render_page_img(
                                        slot.page_index,
                                        half,
                                        format!("Page {}{}", slot.page_index + 1, half_label),
                                    )}
                                </div>
                            }
                            .into_any();
                        }

                        let Some(sp) = active_spread.get() else {
                            return view! { <div class="comic-status-card">"No spread available."</div> }.into_any();
                        };
                        let visual_pages = spread_visual_order(&sp, is_rtl.get());
                        let is_pair = visual_pages.len() == 2;
                        let spread_cls = if is_pair {
                            "comic-spread-container comic-spread-pair"
                        } else {
                            "comic-spread-container"
                        };
                        view! {
                            <div class=spread_cls style=stage_transform>
                                {visual_pages
                                    .into_iter()
                                    .map(|idx| render_page_img(idx, None, format!("Page {}", idx + 1)))
                                    .collect_view()}
                            </div>
                        }
                        .into_any()
                    }}
                </Show>

                // ---- Mihon Custom Color Filter Tint Overlay ----
                <Show when=move || prefs.get().color_filter.css_overlay_style().is_some()>
                    <div
                        class="comic-color-filter-overlay"
                        aria-hidden="true"
                        style=move || prefs.get().color_filter.css_overlay_style().unwrap_or_default()
                    ></div>
                </Show>

                // ---- Hidden 3-page lookahead prefetcher ----
                <div class="comic-prefetch-bin" aria-hidden="true">
                    {move || {
                        prefetch_urls
                            .get()
                            .into_iter()
                            .map(|href| view! { <img class="comic-prefetch-img" src=href alt="" decoding="async" /> })
                            .collect_view()
                    }}
                </div>
            </div>

            // ---- Translucent Tap Zone Visual Guide (clipped to reader canvas) ----
            <Show when=move || prefs.get().show_tap_zones>
                <TapZoneGuideOverlay
                    preset=prefs.get().tap_zone_preset
                    is_rtl=is_rtl.get()
                    inverted=prefs.get().invert_tap_zones
                />
            </Show>

            // ---- Always-on compact page number badge (when enabled) ----
            <Show when=move || { prefs.get().show_page_number && page_count.get() > 0 }>
                <div class="comic-page-number-overlay" aria-live="polite">
                    {move || format!("{} / {}", current_page.get() + 1, page_count.get())}
                </div>
            </Show>

            // ---- Chapter Transition Card (Mihon-style) ----
            <Show when=move || transition_card.get().is_some()>
                {move || {
                    let card = transition_card.get()?;
                    let nav: ComicSeriesNavDto = series_nav.get()?;
                    let cur_title = title_stored.get_value();
                    let (heading, target_id, btn_label) = match card {
                        ComicTransitionCard::NextChapter => {
                            let id = nav.next_book_id?;
                            let next_label = nav
                                .next_volume_label
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(|| "Next Volume".to_string());
                            (
                                format!("Finished: {cur_title} → Next: {next_label}"),
                                id,
                                format!("Open Next ({next_label}) →"),
                            )
                        }
                        ComicTransitionCard::PrevChapter => {
                            let id = nav.prev_book_id?;
                            let prev_label = nav
                                .prev_volume_label
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(|| "Previous Volume".to_string());
                            (
                                format!("Start of {cur_title} ← Previous: {prev_label}"),
                                id,
                                format!("← Open Previous ({prev_label})"),
                            )
                        }
                    };
                    Some(view! {
                        <div class="comic-transition-backdrop" role="dialog" aria-label="Chapter transition">
                            <div class="comic-transition-card">
                                <p class="comic-transition-series">{nav.series_name}</p>
                                <h3 class="comic-transition-title">{heading}</h3>
                                <div class="comic-transition-actions">
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        on:click=move |_| transition_card.set(None)
                                    >"Stay Here"</button>
                                    <button
                                        type="button"
                                        class="btn btn-primary btn-sm"
                                        on:click=move |_| {
                                            transition_card.set(None);
                                            open_book_id(target_id);
                                        }
                                    >{btn_label}</button>
                                </div>
                            </div>
                        </div>
                    })
                }}
            </Show>

            // ---- Filmstrip Thumbnail Scrubber ----
            <Show when=move || { scrubber_open.get() && page_count.get() > 0 }>
                <section class="comic-scrubber-bar" aria-label="Page thumbnail filmstrip">
                    <div class="comic-filmstrip-track">
                        {move || {
                            let total = page_count.get();
                            let active = current_page.get();
                            let client = state.client();
                            (0..total)
                                .map(|idx| {
                                    let thumb_src = client.comic_page_url(book_id, idx, true, false, None);
                                    let cls = if idx == active {
                                        "comic-thumb-btn active"
                                    } else {
                                        "comic-thumb-btn"
                                    };
                                    view! {
                                        <button
                                            type="button"
                                            class=cls
                                            aria-label=format!("Go to page {}", idx + 1)
                                            aria-current=if idx == active { Some("page") } else { None }
                                            on:click=move |_| jump_to_page(idx)
                                        >
                                            <img src=thumb_src alt="" loading="lazy" decoding="async" />
                                            <span>{idx + 1}</span>
                                        </button>
                                    }
                                })
                                .collect_view()
                        }}
                    </div>
                </section>
            </Show>

            // ---- Bottom HUD Bar ----
            <Show when=move || { hud_visible.get() && page_count.get() > 0 }>
                <footer class="comic-hud-bottom" role="toolbar" aria-label="Comic page navigation">
                    <button
                        type="button"
                        class="btn btn-sm"
                        aria-label="Previous page"
                        on:click=move |_| step_page(-1)
                    >"◀ Prev"</button>

                    <input
                        type="range"
                        class="comic-page-slider"
                        min="0"
                        max=move || page_count.get().saturating_sub(1).to_string()
                        prop:value=move || current_page.get().to_string()
                        aria-label="Jump to comic page"
                        on:input=move |ev| {
                            if let Ok(val) = event_target_value(&ev).parse::<usize>() {
                                jump_to_page(val);
                            }
                        }
                    />

                    <span class="comic-hud-counter">
                        {move || format!("{} / {}", current_page.get() + 1, page_count.get())}
                    </span>

                    <Show when=move || is_on_final_page.get() && !prefs.get().incognito>
                        <button
                            type="button"
                            class="btn btn-primary btn-sm"
                            disabled=move || mark_read_busy.get() || chapter_marked_read.get()
                            on:click=mark_chapter_read
                        >
                            {move || if chapter_marked_read.get() { "✓ Read" } else { "✓ Mark chapter read" }}
                        </button>
                    </Show>

                    <button
                        type="button"
                        class="btn btn-sm"
                        aria-label="Next page"
                        on:click=move |_| step_page(1)
                    >"Next ▶"</button>
                </footer>
            </Show>

            // ---- ComicInfo Metadata Drawer ----
            <Show when=move || info_open.get() && comic_info.get().is_some()>
                {move || comic_info.get().map(render_info_drawer)}
            </Show>

            // ---- Mihon Settings Sheet / Gear Drawer ----
            <Show when=move || settings_open.get()>
                <aside class="comic-settings-sheet" role="dialog" aria-label="Comic reader settings">
                    <div class="comic-drawer-header">
                        <h3>"Comic Reader Settings"</h3>
                        <button
                            type="button"
                            class="btn btn-sm"
                            aria-label="Close comic settings"
                            on:click=move |_| settings_open.set(false)
                        >"✕"</button>
                    </div>

                    <div class="comic-settings-body">
                        <label class="comic-setting-field">
                            <span>"Reading Mode"</span>
                            <select
                                prop:value=move || prefs.get().mode.as_key()
                                on:change=move |ev| {
                                    if let Some(m) = ComicReadingMode::from_key(&event_target_value(&ev)) {
                                        prefs.update(|p| p.mode = m);
                                    }
                                }
                            >
                                {ComicReadingMode::ALL.iter().map(|&m| view! {
                                    <option value=m.as_key()>{m.label()}</option>
                                }).collect_view()}
                            </select>
                        </label>

                        <label class="comic-setting-field">
                            <span>"Scale / Fit"</span>
                            <select
                                prop:value=move || prefs.get().fit.as_key()
                                on:change=move |ev| {
                                    if let Some(f) = ComicFitMode::from_key(&event_target_value(&ev)) {
                                        prefs.update(|p| p.fit = f);
                                    }
                                }
                            >
                                {ComicFitMode::ALL.iter().map(|&f| view! {
                                    <option value=f.as_key()>{f.label()}</option>
                                }).collect_view()}
                            </select>
                        </label>

                        <div class="comic-setting-row">
                            <span>"Background"</span>
                            <div class="comic-pill-group">
                                {ComicBackground::ALL.iter().map(|&bg| view! {
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        class:active=move || prefs.get().background == bg
                                        on:click=move |_| prefs.update(|p| p.background = bg)
                                    >{bg.label()}</button>
                                }).collect_view()}
                            </div>
                        </div>

                        <div class="comic-setting-toggles">
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || prefs.get().solo_cover
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        prefs.update(|p| p.solo_cover = checked);
                                    }
                                />
                                <span>"Solo Cover Page"</span>
                            </label>
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || prefs.get().split_wide_pages
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        prefs.update(|p| p.split_wide_pages = checked);
                                    }
                                />
                                <span>"Split Wide Pages"</span>
                            </label>
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || prefs.get().crop_borders
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        prefs.update(|p| p.crop_borders = checked);
                                    }
                                />
                                <span>"Auto Crop Borders"</span>
                            </label>
                            <Show when=move || prefs.get().mode.is_webtoon() && prefs.get().crop_borders>
                                <label class="comic-toggle comic-toggle-sub">
                                    <input
                                        type="checkbox"
                                        prop:checked=move || webtoon_crop_override.get()
                                        on:change=move |ev| webtoon_crop_override.set(event_target_checked(&ev))
                                    />
                                    <span>"Allow Border Crop in Webtoon (auto-paused by default)"</span>
                                </label>
                            </Show>
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || prefs.get().auto_webtoon
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        prefs.update(|p| p.auto_webtoon = checked);
                                    }
                                />
                                <span>"Auto-Webtoon for Tall Strips"</span>
                            </label>
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || prefs.get().webtoon_gaps
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        prefs.update(|p| p.webtoon_gaps = checked);
                                    }
                                />
                                <span>"Webtoon Page Gaps"</span>
                            </label>
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || prefs.get().show_page_number
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        prefs.update(|p| p.show_page_number = checked);
                                    }
                                />
                                <span>"Show Page Number"</span>
                            </label>
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || prefs.get().invert_volume_keys
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        prefs.update(|p| p.invert_volume_keys = checked);
                                    }
                                />
                                <span>"Invert Volume Keys"</span>
                            </label>
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || prefs.get().incognito
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        prefs.update(|p| p.incognito = checked);
                                    }
                                />
                                <span>"Incognito Mode (skip history & sync)"</span>
                            </label>
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || has_book_override.get()
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        has_book_override.set(checked);
                                        prefs.update(|p| p.per_book_override = checked);
                                        if !checked {
                                            remove_storage(&comic_book_prefs_key(book_id));
                                        }
                                    }
                                />
                                <span>"Override Settings for This Book Only"</span>
                            </label>
                        </div>

                        <label class="comic-setting-field">
                            <span>{move || format!("Webtoon Side Padding: {}%", prefs.get().webtoon_padding_pct)}</span>
                            <input
                                type="range"
                                min="0"
                                max="25"
                                prop:value=move || prefs.get().webtoon_padding_pct.to_string()
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<u8>() {
                                        prefs.update(|p| p.webtoon_padding_pct = v.min(25));
                                    }
                                }
                            />
                        </label>

                        <hr class="comic-divider" />

                        <label class="comic-setting-field">
                            <span>"Tap Zone Preset"</span>
                            <select
                                prop:value=move || prefs.get().tap_zone_preset.as_key()
                                on:change=move |ev| {
                                    if let Some(t) = ComicTapZonePreset::from_key(&event_target_value(&ev)) {
                                        prefs.update(|p| p.tap_zone_preset = t);
                                    }
                                }
                            >
                                {ComicTapZonePreset::ALL.iter().map(|&t| view! {
                                    <option value=t.as_key()>{t.label()}</option>
                                }).collect_view()}
                            </select>
                        </label>

                        <div class="comic-setting-toggles">
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || prefs.get().invert_tap_zones
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        prefs.update(|p| p.invert_tap_zones = checked);
                                    }
                                />
                                <span>"Invert Tap Zones"</span>
                            </label>
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || prefs.get().show_tap_zones
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        prefs.update(|p| p.show_tap_zones = checked);
                                    }
                                />
                                <span>"Show Tap Zones Overlay"</span>
                            </label>
                        </div>

                        <hr class="comic-divider" />

                        <label class="comic-setting-field">
                            <span>{move || format!("Zoom: {}%", prefs.get().zoom_pct)}</span>
                            <input
                                type="range"
                                min=COMIC_ZOOM_MIN.to_string()
                                max=COMIC_ZOOM_MAX.to_string()
                                step="5"
                                prop:value=move || prefs.get().zoom_pct.to_string()
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<u16>() {
                                        prefs.update(|p| p.zoom_pct = clamp_comic_zoom(v));
                                    }
                                }
                            />
                        </label>

                        <label class="comic-setting-field">
                            <span>"Zoom Start Position"</span>
                            <select
                                prop:value=move || prefs.get().zoom_start.as_key()
                                on:change=move |ev| {
                                    if let Some(z) = ComicZoomStart::from_key(&event_target_value(&ev)) {
                                        prefs.update(|p| p.zoom_start = z);
                                    }
                                }
                            >
                                {ComicZoomStart::ALL.iter().map(|&z| view! {
                                    <option value=z.as_key()>{z.label()}</option>
                                }).collect_view()}
                            </select>
                        </label>

                        <hr class="comic-divider" />

                        <div class="comic-setting-toggles">
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || prefs.get().color_filter.enabled
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        prefs.update(|p| p.color_filter.enabled = checked);
                                    }
                                />
                                <span>"Custom Color Filter Overlay"</span>
                            </label>
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || prefs.get().color_filter.grayscale
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        prefs.update(|p| p.color_filter.grayscale = checked);
                                    }
                                />
                                <span>"Grayscale"</span>
                            </label>
                            <label class="comic-toggle">
                                <input
                                    type="checkbox"
                                    prop:checked=move || prefs.get().color_filter.invert
                                    on:change=move |ev| {
                                        let checked = event_target_checked(&ev);
                                        prefs.update(|p| p.color_filter.invert = checked);
                                    }
                                />
                                <span>"Invert Colors"</span>
                            </label>
                        </div>

                        <label class="comic-setting-field">
                            <span>"Tint Color"</span>
                            <input
                                type="color"
                                prop:value=move || {
                                    let f = prefs.get().color_filter;
                                    format_hex_color(f.r, f.g, f.b)
                                }
                                on:input=move |ev| {
                                    if let Some((r, g, b)) = parse_hex_color(&event_target_value(&ev)) {
                                        prefs.update(|p| {
                                            p.color_filter.r = r;
                                            p.color_filter.g = g;
                                            p.color_filter.b = b;
                                        });
                                    }
                                }
                            />
                        </label>

                        <label class="comic-setting-field">
                            <span>{move || format!("Tint Opacity: {}%", (prefs.get().color_filter.a * 100.0).round() as i32)}</span>
                            <input
                                type="range"
                                min="0"
                                max="80"
                                prop:value=move || ((prefs.get().color_filter.a * 100.0).round() as i32).to_string()
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                                        prefs.update(|p| p.color_filter.a = (v / 100.0).clamp(0.0, 0.8));
                                    }
                                }
                            />
                        </label>

                        <label class="comic-setting-field">
                            <span>"Blend Mode"</span>
                            <select
                                prop:value=move || prefs.get().color_filter.blend_mode.as_key()
                                on:change=move |ev| {
                                    if let Some(bm) = ComicColorBlendMode::from_key(&event_target_value(&ev)) {
                                        prefs.update(|p| p.color_filter.blend_mode = bm);
                                    }
                                }
                            >
                                {ComicColorBlendMode::ALL.iter().map(|&bm| view! {
                                    <option value=bm.as_key()>{bm.label()}</option>
                                }).collect_view()}
                            </select>
                        </label>

                        <label class="comic-setting-field">
                            <span>{move || format!("Custom Brightness: {:+}%", prefs.get().color_filter.brightness_pct)}</span>
                            <input
                                type="range"
                                min="-75"
                                max="100"
                                step="5"
                                prop:value=move || prefs.get().color_filter.brightness_pct.to_string()
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<i16>() {
                                        prefs.update(|p| p.color_filter.brightness_pct = v.clamp(-75, 100));
                                    }
                                }
                            />
                        </label>

                        <div class="comic-settings-footer">
                            <button
                                type="button"
                                class="btn btn-sm"
                                on:click=move |_| prefs.update(|p| p.color_filter = ComicColorFilter::default())
                            >"Reset Color Filter"</button>
                            <button
                                type="button"
                                class="btn btn-sm"
                                on:click=move |_| reset_prefs()
                            >
                                {move || if has_book_override.get() { "Clear Book Override" } else { "Reset All" }}
                            </button>
                        </div>
                    </div>
                </aside>
            </Show>
        </div>
    }
}
