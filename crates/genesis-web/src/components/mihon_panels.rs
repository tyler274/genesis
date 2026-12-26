//! Mihon / Tachiyomi ecosystem UI components: Category tabs & manager modal,
//! Series Hub drawer, external Tracker binding panel, per-book quick controls,
//! and Local Source import / JSON backup & restore panel.

use std::collections::BTreeSet;

use crate::api_types::{
    ImportMihonLocalResponseDto, MihonBackupBundleDto, MihonCategoryDto,
};

/// Allowed tracker reading statuses matching `genesis-server::trackers_api`.
pub const TRACKER_STATUSES: &[(&str, &str)] = &[
    ("reading", "Reading"),
    ("completed", "Completed"),
    ("on_hold", "On Hold"),
    ("dropped", "Dropped"),
    ("plan_to_read", "Plan to Read"),
    ("rereading", "Rereading"),
];

/// Returns a human-readable label for a tracker status key.
pub fn tracker_status_label(status: &str) -> &'static str {
    match status.trim().to_ascii_lowercase().as_str() {
        "reading" => "Reading",
        "completed" => "Completed",
        "on_hold" => "On Hold",
        "dropped" => "Dropped",
        "plan_to_read" => "Plan to Read",
        "rereading" => "Rereading",
        _ => "Unknown",
    }
}

/// Validates and normalizes an external tracker URL.
///
/// Only `https://` URLs with a non-empty host and no whitespace or control characters
/// are accepted. All other schemes (`javascript:`, `data:`, `http://`, relative paths)
/// are rejected.
pub fn safe_tracker_url(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        &trimmed[8..]
    } else {
        return None;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || host.starts_with('.') {
        return None;
    }
    Some(trimmed.to_string())
}

/// Resolves a safe external `https://` URL for a tracker row.
///
/// When `remote_url` is present and non-empty, it is strictly validated with
/// [`safe_tracker_url`] (rejecting unsafe schemes instead of overwriting them).
/// When `remote_url` is omitted or blank, a canonical `https://` URL is built
/// for known tracker services (`anilist`, `mal`/`myanimelist`, `kitsu`,
/// `mangaupdates`, `shikimori`) using a validated `remote_id`.
pub fn resolve_tracker_link_url(
    service: &str,
    remote_id: &str,
    remote_url: Option<&str>,
) -> Option<String> {
    if let Some(raw) = remote_url {
        if !raw.trim().is_empty() {
            return safe_tracker_url(Some(raw));
        }
    }
    let id = remote_id.trim();
    if id.is_empty()
        || id.contains("..")
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return None;
    }
    let built = match service.trim().to_ascii_lowercase().as_str() {
        "anilist" => format!("https://anilist.co/manga/{id}"),
        "mal" | "myanimelist" => format!("https://myanimelist.net/manga/{id}"),
        "kitsu" => format!("https://kitsu.io/manga/{id}"),
        "mangaupdates" => format!("https://www.mangaupdates.com/series/{id}"),
        "shikimori" => format!("https://shikimori.one/mangas/{id}"),
        _ => return None,
    };
    safe_tracker_url(Some(&built))
}

/// Formats a compact chapter progress readout for a tracker link (e.g. `12 / 24`).
pub fn format_tracker_progress(last_chapter: Option<f64>, total: Option<i64>) -> String {
    let current = match last_chapter {
        Some(v) if v.is_finite() && v >= 0.0 => {
            if (v - v.round()).abs() < 1e-6 {
                format!("{:.0}", v.round())
            } else {
                format!("{v}")
            }
        }
        _ => "0".to_string(),
    };
    match total {
        Some(t) if t > 0 => format!("{current} / {t}"),
        _ => format!("{current} / —"),
    }
}

/// Formats a compact page progress badge label for a series chapter row.
pub fn format_chapter_page_progress(last_page: usize, total_pages: usize) -> String {
    if total_pages == 0 {
        "—".to_string()
    } else {
        let clamped = last_page.min(total_pages);
        format!("p. {clamped} / {total_pages}")
    }
}

/// Filters items against the active category membership set.
///
/// When `active_category_id` is `None` ("All"), every item is returned unchanged.
pub fn filter_books_by_category_ids<T>(
    items: Vec<T>,
    active_category_id: Option<i64>,
    member_ids: &BTreeSet<i64>,
    id_fn: impl Fn(&T) -> i64,
) -> Vec<T> {
    if active_category_id.is_none() {
        return items;
    }
    items
        .into_iter()
        .filter(|item| member_ids.contains(&id_fn(item)))
        .collect()
}

/// Sorts categories by `sort_order`, then case-insensitive `name`, then `id`.
pub fn sort_categories_for_display(cats: &mut [MihonCategoryDto]) {
    cats.sort_by(|a, b| {
        a.sort_order
            .cmp(&b.sort_order)
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Computes the `(id, new_sort_order)` pair to swap when moving a category up or down.
pub fn compute_reordered_categories(
    cats: &[MihonCategoryDto],
    index: usize,
    move_up: bool,
) -> Option<((i64, i64), (i64, i64))> {
    if index >= cats.len() {
        return None;
    }
    let neighbor = if move_up {
        index.checked_sub(1)?
    } else {
        let next = index + 1;
        if next >= cats.len() {
            return None;
        }
        next
    };
    let a = &cats[index];
    let b = &cats[neighbor];
    // Guarantee distinct sort_order values even when existing records share a default order.
    let (new_a_order, new_b_order) = if a.sort_order == b.sort_order {
        (neighbor as i64, index as i64)
    } else {
        (b.sort_order, a.sort_order)
    };
    Some(((a.id, new_a_order), (b.id, new_b_order)))
}

/// Parses and validates a Mihon JSON backup payload before calling restore.
pub fn parse_mihon_backup_json(raw: &str) -> Result<MihonBackupBundleDto, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Paste a Mihon backup JSON payload or select a backup file.".to_string());
    }
    serde_json::from_str::<MihonBackupBundleDto>(trimmed)
        .map_err(|e| format!("Invalid Mihon backup JSON: {e}"))
}

/// Formats a human-readable summary of a local Mihon import or dry run.
pub fn format_import_summary(resp: &ImportMihonLocalResponseDto) -> String {
    let mode = if resp.dry_run { "Dry run" } else { "Import" };
    format!(
        "{mode}: {} series · {} chapter(s) · {} packed · {} imported · {} skipped",
        resp.series_count,
        resp.chapter_count,
        resp.packed_count,
        resp.imported_count,
        resp.skipped_count
    )
}

#[cfg(target_arch = "wasm32")]
mod ui {
    use std::collections::{BTreeMap, BTreeSet};

    use leptos::prelude::*;
    use leptos::task::spawn_local;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;
    use web_sys::{FileReader, HtmlInputElement};

    use super::{
        TRACKER_STATUSES, compute_reordered_categories, format_chapter_page_progress,
        format_import_summary, format_tracker_progress, parse_mihon_backup_json,
        resolve_tracker_link_url, safe_tracker_url, sort_categories_for_display,
        tracker_status_label,
    };
    use crate::api::trigger_binary_download;
    use crate::api_types::{
        ChapterStateRequestDto, CreateCategoryRequestDto, CreateTrackerLinkRequestDto,
        ImportMihonLocalRequestDto, ImportMihonLocalResponseDto, MarkSeriesChaptersRequestDto,
        MihonCategoryDto, MihonRestoreResponseDto, SeriesDetailResponseDto, TrackerLinkDto,
        TrackerServiceDto, UpdateCategoryRequestDto, UpdateTrackerLinkRequestDto,
    };
    use crate::components::a11y::use_focus_trap;
    use crate::state::{AppState, ToastKind};

    fn parse_optional_f64(raw: &str) -> Result<Option<f64>, String> {
        let t = raw.trim();
        if t.is_empty() {
            return Ok(None);
        }
        let val = t
            .parse::<f64>()
            .map_err(|_| format!("Invalid number: '{t}'"))?;
        if !val.is_finite() || val < 0.0 {
            return Err("Value must be a non-negative number.".to_string());
        }
        Ok(Some(val))
    }

    /// Horizontal scrollable category filter pills (`All` + user categories + `Manage`).
    #[component]
    pub fn CategoryTabsBar(
        categories: Signal<Vec<MihonCategoryDto>>,
        selected_category: RwSignal<Option<i64>>,
        total_books: Signal<usize>,
        on_manage: Callback<()>,
        #[prop(optional)] incognito: Signal<bool>,
        #[prop(optional)] loading: Signal<bool>,
    ) -> impl IntoView {
        view! {
            <div class="mihon-category-bar" role="tablist" aria-label="Library categories">
                <div class="mihon-category-scroll">
                    <button
                        type="button"
                        role="tab"
                        aria-selected=move || if selected_category.get().is_none() { "true" } else { "false" }
                        class=move || {
                            if selected_category.get().is_none() {
                                "mihon-category-pill active"
                            } else {
                                "mihon-category-pill"
                            }
                        }
                        on:click=move |_| selected_category.set(None)
                    >
                        <span>"All"</span>
                        <span class="mihon-pill-count">{move || total_books.get().to_string()}</span>
                    </button>

                    <For
                        each=move || categories.get()
                        key=|c| (c.id, c.sort_order, c.name.clone(), c.book_count)
                        children=move |cat| {
                            let cid = cat.id;
                            let name = cat.name.clone();
                            let count = cat.book_count;
                            view! {
                                <button
                                    type="button"
                                    role="tab"
                                    aria-selected=move || if selected_category.get() == Some(cid) { "true" } else { "false" }
                                    class=move || {
                                        if selected_category.get() == Some(cid) {
                                            "mihon-category-pill active"
                                        } else {
                                            "mihon-category-pill"
                                        }
                                    }
                                    on:click=move |_| selected_category.set(Some(cid))
                                >
                                    <span>{name.clone()}</span>
                                    <span class="mihon-pill-count">{count.to_string()}</span>
                                </button>
                            }
                        }
                    />
                </div>

                <div class="mihon-category-actions">
                    <Show when=move || loading.get()>
                        <span class="subtle" style="font-size:0.78rem;">"Filtering…"</span>
                    </Show>
                    <Show when=move || incognito.get()>
                        <span class="badge comic-incognito-badge" role="status" title="Incognito reading active — progress not persisted">
                            "Incognito"
                        </span>
                    </Show>
                    <button
                        type="button"
                        class="btn btn-sm mihon-manage-btn"
                        aria-label="Manage categories"
                        on:click=move |_| on_manage.run(())
                    >
                        "Manage"
                    </button>
                </div>
            </div>
        }
    }

    /// Accessible modal for creating, renaming, reordering, and deleting user categories.
    #[component]
    pub fn CategoryManagerModal(
        open: RwSignal<bool>,
        categories: RwSignal<Vec<MihonCategoryDto>>,
        selected_category: RwSignal<Option<i64>>,
        on_changed: Callback<()>,
    ) -> impl IntoView {
        let state = expect_context::<AppState>();
        let new_name = RwSignal::new(String::new());
        let rename_drafts = RwSignal::new(BTreeMap::<i64, String>::new());
        let busy = RwSignal::new(false);
        let error_msg = RwSignal::new(None::<String>);

        use_focus_trap(open.into(), "category-manager-modal");

        let sync_drafts = move |list: &[MihonCategoryDto]| {
            let mut map = BTreeMap::new();
            for c in list {
                map.insert(c.id, c.name.clone());
            }
            rename_drafts.set(map);
        };

        let reload = move || {
            let client = state.client();
            spawn_local(async move {
                match client.list_categories().await {
                    Ok(resp) => {
                        let mut list = resp.categories;
                        sort_categories_for_display(&mut list);
                        sync_drafts(&list);
                        categories.set(list);
                        on_changed.run(());
                    }
                    Err(e) => error_msg.set(Some(format!("Failed to load categories: {e}"))),
                }
            });
        };

        Effect::new(move |_| {
            if open.get() {
                error_msg.set(None);
                let current = categories.get_untracked();
                sync_drafts(&current);
            }
        });

        let on_create = move |ev: leptos::ev::SubmitEvent| {
            ev.prevent_default();
            let trimmed = new_name.get_untracked().trim().to_string();
            if trimmed.is_empty() {
                error_msg.set(Some("Enter a category name.".to_string()));
                return;
            }
            let next_order = categories
                .get_untracked()
                .iter()
                .map(|c| c.sort_order)
                .max()
                .map(|m| m + 1)
                .unwrap_or(0);
            let client = state.client();
            busy.set(true);
            error_msg.set(None);
            spawn_local(async move {
                match client
                    .create_category(&CreateCategoryRequestDto {
                        name: trimmed,
                        sort_order: Some(next_order),
                        flags: None,
                    })
                    .await
                {
                    Ok(cat) => {
                        new_name.set(String::new());
                        state.push_toast(
                            format!("Created category \"{}\"", cat.name),
                            ToastKind::Ok,
                        );
                        reload();
                    }
                    Err(e) => error_msg.set(Some(format!("Could not create category: {e}"))),
                }
                busy.set(false);
            });
        };

        let on_rename = move |cat_id: i64| {
            let draft = rename_drafts
                .get_untracked()
                .get(&cat_id)
                .cloned()
                .unwrap_or_default();
            let trimmed = draft.trim().to_string();
            if trimmed.is_empty() {
                error_msg.set(Some("Category name cannot be empty.".to_string()));
                return;
            }
            let client = state.client();
            busy.set(true);
            error_msg.set(None);
            spawn_local(async move {
                match client
                    .update_category(
                        cat_id,
                        &UpdateCategoryRequestDto {
                            name: Some(trimmed.clone()),
                            sort_order: None,
                            flags: None,
                        },
                    )
                    .await
                {
                    Ok(_) => {
                        state.push_toast(format!("Renamed category to \"{trimmed}\""), ToastKind::Ok);
                        reload();
                    }
                    Err(e) => error_msg.set(Some(format!("Could not rename category: {e}"))),
                }
                busy.set(false);
            });
        };

        let on_move = move |index: usize, move_up: bool| {
            let snapshot = categories.get_untracked();
            let Some(((id_a, order_a), (id_b, order_b))) =
                compute_reordered_categories(&snapshot, index, move_up)
            else {
                return;
            };
            let client = state.client();
            busy.set(true);
            error_msg.set(None);
            spawn_local(async move {
                let r1 = client
                    .update_category(
                        id_a,
                        &UpdateCategoryRequestDto {
                            name: None,
                            sort_order: Some(order_a),
                            flags: None,
                        },
                    )
                    .await;
                let r2 = client
                    .update_category(
                        id_b,
                        &UpdateCategoryRequestDto {
                            name: None,
                            sort_order: Some(order_b),
                            flags: None,
                        },
                    )
                    .await;
                match (r1, r2) {
                    (Ok(_), Ok(_)) => reload(),
                    (Err(e), _) | (_, Err(e)) => {
                        error_msg.set(Some(format!("Could not reorder categories: {e}")));
                        reload();
                    }
                }
                busy.set(false);
            });
        };

        let on_delete = move |cat_id: i64, cat_name: String| {
            let client = state.client();
            busy.set(true);
            error_msg.set(None);
            spawn_local(async move {
                match client.delete_category(cat_id).await {
                    Ok(_) => {
                        if selected_category.get_untracked() == Some(cat_id) {
                            selected_category.set(None);
                        }
                        state.push_toast(format!("Deleted category \"{cat_name}\""), ToastKind::Ok);
                        reload();
                    }
                    Err(e) => error_msg.set(Some(format!("Could not delete category: {e}"))),
                }
                busy.set(false);
            });
        };

        view! {
            <Show when=move || open.get()>
                <div class="drawer-backdrop" on:click=move |_| open.set(false)>
                    <div
                        id="category-manager-modal"
                        class="modal mihon-category-modal"
                        role="dialog"
                        aria-modal="true"
                        aria-labelledby="category-manager-title"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <div class="drawer-header">
                            <div>
                                <h2 id="category-manager-title" style="margin:0;font-family:var(--font-serif);font-size:1.25rem;">
                                    "Manage Categories"
                                </h2>
                                <div class="subtle">"Create, rename, reorder, or delete Mihon-style library tabs."</div>
                            </div>
                            <button
                                type="button"
                                class="btn btn-ghost btn-sm"
                                aria-label="Close category manager"
                                on:click=move |_| open.set(false)
                            >"×"</button>
                        </div>

                        <div class="drawer-body stack">
                            <Show when=move || error_msg.get().is_some()>
                                <div class="banner banner-error" role="alert">
                                    <span>{move || error_msg.get().unwrap_or_default()}</span>
                                </div>
                            </Show>

                            <form class="row mihon-category-create-form" on:submit=on_create>
                                <input
                                    type="text"
                                    class="input input-sm"
                                    style="flex:1;min-width:160px;"
                                    aria-label="New category name"
                                    placeholder="New category name (e.g. Manga, Reading List)…"
                                    prop:value=new_name
                                    on:input=move |ev| new_name.set(event_target_value(&ev))
                                />
                                <button type="submit" class="btn btn-primary btn-sm" disabled=busy>
                                    {move || if busy.get() { "Working…" } else { "+ Add" }}
                                </button>
                            </form>

                            <Show
                                when=move || !categories.get().is_empty()
                                fallback=|| view! {
                                    <div class="empty-state" style="padding:18px;">
                                        <p class="muted" style="margin:0;">"No categories yet. Add one above to organize your library."</p>
                                    </div>
                                }
                            >
                                <div class="mihon-category-list" role="list" aria-label="Existing categories">
                                    <For
                                        each={move || {
                                            categories
                                                .get()
                                                .into_iter()
                                                .enumerate()
                                                .collect::<Vec<_>>()
                                        }}
                                        key=|(_, c)| (c.id, c.sort_order, c.name.clone(), c.book_count)
                                        children=move |(idx, cat)| {
                                            let cid = cat.id;
                                            let cname = cat.name.clone();
                                            let count = cat.book_count;
                                            let total_len = move || categories.get().len();
                                            view! {
                                                <div class="mihon-category-row" role="listitem">
                                                    <div class="mihon-reorder-group">
                                                        <button
                                                            type="button"
                                                            class="btn btn-ghost btn-sm"
                                                            aria-label=format!("Move {} up", cname)
                                                            title="Move up"
                                                            disabled=move || busy.get() || idx == 0
                                                            on:click=move |_| on_move(idx, true)
                                                        >"↑"</button>
                                                        <button
                                                            type="button"
                                                            class="btn btn-ghost btn-sm"
                                                            aria-label=format!("Move {} down", cname)
                                                            title="Move down"
                                                            disabled={move || busy.get() || idx + 1 >= total_len()}
                                                            on:click=move |_| on_move(idx, false)
                                                        >"↓"</button>
                                                    </div>
                                                    <input
                                                        type="text"
                                                        class="input input-sm"
                                                        style="flex:1;min-width:120px;"
                                                        aria-label=format!("Rename {}", cname)
                                                        prop:value=move || {
                                                            rename_drafts
                                                                .get()
                                                                .get(&cid)
                                                                .cloned()
                                                                .unwrap_or_else(|| cname.clone())
                                                        }
                                                        on:input=move |ev| {
                                                            let val = event_target_value(&ev);
                                                            rename_drafts.update(|m| {
                                                                m.insert(cid, val);
                                                            });
                                                        }
                                                    />
                                                    <span class="mihon-pill-count" title="Books in category">{count.to_string()}</span>
                                                    <button
                                                        type="button"
                                                        class="btn btn-sm"
                                                        disabled=busy
                                                        on:click=move |_| on_rename(cid)
                                                    >"Save"</button>
                                                    <button
                                                        type="button"
                                                        class="btn btn-danger btn-sm"
                                                        aria-label=format!("Delete category {}", cat.name)
                                                        disabled=busy
                                                        on:click=move |_| on_delete(cid, cat.name.clone())
                                                    >"Delete"</button>
                                                </div>
                                            }
                                        }
                                    />
                                </div>
                            </Show>
                        </div>
                    </div>
                </div>
            </Show>
        }
    }

    /// Series Hub drawer showing cover, stats, "Resume Next Unread" CTA, bulk read/unread
    /// actions, and per-chapter progress/bookmark/scanlator controls.
    #[component]
    pub fn SeriesHubDrawer(
        series_name: RwSignal<Option<String>>,
        on_open_book: Callback<i64>,
        #[prop(optional)] on_changed: Option<Callback<()>>,
        #[prop(optional)] cover_book_id: Option<Signal<Option<i64>>>,
    ) -> impl IntoView {
        let state = expect_context::<AppState>();
        let detail = RwSignal::new(None::<SeriesDetailResponseDto>);
        let fallback_cover_id = RwSignal::new(None::<i64>);
        let cover_img_failed = RwSignal::new(false);
        let loading = RwSignal::new(false);
        let busy = RwSignal::new(false);
        let error_msg = RwSignal::new(None::<String>);

        use_focus_trap(
            Signal::derive(move || series_name.get().is_some()),
            "series-hub-drawer",
        );

        let fetch_series = move |name: String| {
            let client = state.client();
            loading.set(true);
            error_msg.set(None);
            fallback_cover_id.set(None);
            cover_img_failed.set(false);
            spawn_local(async move {
                match client.get_series(&name).await {
                    Ok(resp) => {
                        let needs_probe = resp.cover_book_id.is_none()
                            && cover_book_id.is_none_or(|s| s.get_untracked().is_none());
                        let first_book_id = resp.chapters.first().map(|c| c.book_id);
                        detail.set(Some(resp));
                        if needs_probe
                            && let Some(first_id) = first_book_id
                            && let Ok(book) = client.get_book(first_id).await
                            && book.has_cover
                            && series_name.get_untracked().as_deref() == Some(name.as_str())
                        {
                            fallback_cover_id.set(Some(book.id));
                        }
                    }
                    Err(e) => error_msg.set(Some(format!("Failed to load series: {e}"))),
                }
                loading.set(false);
            });
        };

        Effect::new(move |_| {
            if let Some(name) = series_name.get() {
                fetch_series(name);
            } else {
                detail.set(None);
                fallback_cover_id.set(None);
                cover_img_failed.set(false);
                error_msg.set(None);
            }
        });

        let run_bulk = move |action: &'static str, up_to: Option<i64>| {
            let Some(name) = series_name.get_untracked() else {
                return;
            };
            let client = state.client();
            busy.set(true);
            error_msg.set(None);
            spawn_local(async move {
                match client
                    .mark_series_chapters(
                        &name,
                        &MarkSeriesChaptersRequestDto {
                            action: action.to_string(),
                            up_to_book_id: up_to,
                            book_ids: None,
                        },
                    )
                    .await
                {
                    Ok(resp) => {
                        state.push_toast(
                            format!("Updated {} chapter(s) in {name}", resp.updated_count),
                            ToastKind::Ok,
                        );
                        if let Some(cb) = on_changed {
                            cb.run(());
                        }
                        fetch_series(name);
                    }
                    Err(e) => error_msg.set(Some(format!("Bulk chapter update failed: {e}"))),
                }
                busy.set(false);
            });
        };

        let toggle_chapter_flag = move |book_id: i64, is_read: Option<bool>, is_bookmarked: Option<bool>| {
            let Some(name) = series_name.get_untracked() else {
                return;
            };
            let client = state.client();
            busy.set(true);
            error_msg.set(None);
            spawn_local(async move {
                match client
                    .post_chapter_state(
                        book_id,
                        &ChapterStateRequestDto {
                            is_read,
                            is_bookmarked,
                            incognito: false,
                            ..Default::default()
                        },
                    )
                    .await
                {
                    Ok(_) => {
                        if let Some(cb) = on_changed {
                            cb.run(());
                        }
                        fetch_series(name);
                    }
                    Err(e) => error_msg.set(Some(format!("Failed updating chapter state: {e}"))),
                }
                busy.set(false);
            });
        };

        view! {
            <Show when=move || series_name.get().is_some()>
                <div class="drawer-backdrop" on:click=move |_| series_name.set(None)>
                    <aside
                        id="series-hub-drawer"
                        class="drawer drawer-wide mihon-series-drawer"
                        role="dialog"
                        aria-modal="true"
                        aria-labelledby="series-hub-title"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <div class="drawer-header">
                            <div>
                                <h2 id="series-hub-title" style="margin:0;font-family:var(--font-serif);font-size:1.35rem;">
                                    {move || series_name.get().unwrap_or_default()}
                                </h2>
                                <div class="subtle">"Series Hub · Chapters & Reading Progress"</div>
                            </div>
                            <button
                                type="button"
                                class="btn btn-ghost btn-sm"
                                aria-label="Close Series Hub"
                                on:click=move |_| series_name.set(None)
                            >"×"</button>
                        </div>

                        <div class="drawer-body stack">
                            <Show when=move || error_msg.get().is_some()>
                                <div class="banner banner-error" role="alert">
                                    <span>{move || error_msg.get().unwrap_or_default()}</span>
                                </div>
                            </Show>

                            <Show when=move || loading.get() && detail.get().is_none()>
                                <div class="muted">"Loading series chapters…"</div>
                            </Show>

                            {move || {
                                let Some(d) = detail.get() else {
                                    return view! { <div /> }.into_any();
                                };
                                let cover_id = d
                                    .cover_book_id
                                    .or_else(|| cover_book_id.and_then(|s| s.get()))
                                    .or_else(|| fallback_cover_id.get());
                                let series_label = d.series_name.clone();
                                let resume_id = d
                                    .next_unread_book_id
                                    .or_else(|| d.chapters.first().map(|c| c.book_id));
                                let status_opt = d.status.clone();
                                let authors_text = d.authors.join(", ");
                                let genres = d.genres.clone();
                                let desc_opt = d.description.clone().filter(|s| !s.trim().is_empty());
                                let total_ch = d.total_chapters;
                                let unread_ch = d.unread_count;
                                let bm_ch = d.bookmarked_count;
                                let chapters = d.chapters.clone();
                                let has_chapters = !chapters.is_empty();
                                let refresh_name = d.series_name.clone();

                                view! {
                                    <div class="mihon-series-header">
                                        {if let Some(cid) = cover_id.filter(|_| !cover_img_failed.get()) {
                                            let src = state.api_url(&format!("/api/books/{cid}/cover"));
                                            let alt = format!("Cover for {series_label}");
                                            view! {
                                                <img
                                                    class="mihon-series-cover"
                                                    src=src
                                                    alt=alt
                                                    loading="lazy"
                                                    on:error=move |_| cover_img_failed.set(true)
                                                />
                                            }
                                            .into_any()
                                        } else {
                                            let alt = format!("No cover for {series_label}");
                                            view! {
                                                <div
                                                    class="mihon-series-cover mihon-series-cover-fallback"
                                                    role="img"
                                                    aria-label=alt
                                                >
                                                    <span class="cover-cloth-ornament" aria-hidden="true">"✦"</span>
                                                </div>
                                            }
                                            .into_any()
                                        }}
                                        <div class="mihon-series-meta">
                                            <div class="row" style="gap:8px;flex-wrap:wrap;align-items:center;">
                                                {status_opt.map(|st| view! {
                                                    <span class="badge">{st}</span>
                                                })}
                                                {(!authors_text.is_empty()).then(|| view! {
                                                    <span class="muted">{authors_text}</span>
                                                })}
                                            </div>
                                            <div class="mihon-series-stats">
                                                <span class="mihon-stat-chip">
                                                    <strong>{total_ch.to_string()}</strong>" chapters"
                                                </span>
                                                <span class="mihon-stat-chip">
                                                    <strong>{unread_ch.to_string()}</strong>" unread"
                                                </span>
                                                <span class="mihon-stat-chip">
                                                    <strong>{bm_ch.to_string()}</strong>" bookmarked"
                                                </span>
                                            </div>
                                            {(!genres.is_empty()).then(|| view! {
                                                <div class="chip-row">
                                                    {genres.into_iter().map(|g| view! {
                                                        <span class="badge">{g}</span>
                                                    }).collect_view()}
                                                </div>
                                            })}
                                            {desc_opt.map(|desc| view! {
                                                <p class="muted mihon-series-desc">{desc}</p>
                                            })}
                                        </div>
                                    </div>

                                    <div class="mihon-series-toolbar">
                                        {resume_id.map(|rid| view! {
                                            <button
                                                type="button"
                                                class="btn btn-primary"
                                                on:click=move |_| {
                                                    series_name.set(None);
                                                    on_open_book.run(rid);
                                                }
                                            >
                                                {if d.next_unread_book_id.is_some() {
                                                    "▶ Resume Next Unread"
                                                } else {
                                                    "📖 Open First Chapter"
                                                }}
                                            </button>
                                        })}
                                        <div class="row" style="gap:6px;flex-wrap:wrap;">
                                            <button
                                                type="button"
                                                class="btn btn-sm"
                                                disabled=busy
                                                on:click=move |_| run_bulk("mark_read", None)
                                            >"Mark All Read"</button>
                                            <button
                                                type="button"
                                                class="btn btn-sm"
                                                disabled=busy
                                                on:click=move |_| run_bulk("mark_unread", None)
                                            >"Mark All Unread"</button>
                                            <button
                                                type="button"
                                                class="btn btn-ghost btn-sm"
                                                disabled=loading
                                                on:click=move |_| fetch_series(refresh_name.clone())
                                            >"↻ Refresh"</button>
                                        </div>
                                    </div>

                                    <Show
                                        when=move || has_chapters
                                        fallback=|| view! {
                                            <div class="empty-state" style="padding:18px;">
                                                <p class="muted" style="margin:0;">"No chapters found in this series."</p>
                                            </div>
                                        }
                                    >
                                        <div class="mihon-chapter-list" role="list" aria-label="Series chapters">
                                            {chapters.clone().into_iter().map(|ch| {
                                                let bid = ch.book_id;
                                                let is_read = ch.is_read;
                                                let is_bm = ch.is_bookmarked;
                                                let progress_lbl = format_chapter_page_progress(
                                                    ch.last_page_read,
                                                    ch.total_pages,
                                                );
                                                let row_cls = if is_read {
                                                    "mihon-chapter-row is-read"
                                                } else {
                                                    "mihon-chapter-row"
                                                };
                                                let read_btn_cls = if is_read {
                                                    "btn btn-sm mihon-check-btn is-active"
                                                } else {
                                                    "btn btn-sm mihon-check-btn"
                                                };
                                                let bm_btn_cls = if is_bm {
                                                    "btn btn-sm mihon-bookmark-btn is-active"
                                                } else {
                                                    "btn btn-sm mihon-bookmark-btn"
                                                };
                                                let scanlator = ch.scanlator.clone().filter(|s| !s.trim().is_empty());
                                                let vol_label = ch.volume_label.clone().filter(|s| !s.trim().is_empty());
                                                view! {
                                                    <div class=row_cls role="listitem">
                                                        <button
                                                            type="button"
                                                            class=read_btn_cls
                                                            aria-pressed=is_read.to_string()
                                                            aria-label=if is_read {
                                                                format!("Mark {} unread", ch.title)
                                                            } else {
                                                                format!("Mark {} read", ch.title)
                                                            }
                                                            title=if is_read { "Read (click to mark unread)" } else { "Unread (click to mark read)" }
                                                            disabled=busy
                                                            on:click=move |_| toggle_chapter_flag(bid, Some(!is_read), None)
                                                        >
                                                            {if is_read { "✓" } else { "○" }}
                                                        </button>
                                                        <button
                                                            type="button"
                                                            class=bm_btn_cls
                                                            aria-pressed=is_bm.to_string()
                                                            aria-label=if is_bm {
                                                                format!("Remove bookmark from {}", ch.title)
                                                            } else {
                                                                format!("Bookmark {}", ch.title)
                                                            }
                                                            title=if is_bm { "Bookmarked" } else { "Bookmark chapter" }
                                                            disabled=busy
                                                            on:click=move |_| toggle_chapter_flag(bid, None, Some(!is_bm))
                                                        >
                                                            {if is_bm { "🔖" } else { "🏷" }}
                                                        </button>
                                                        <div class="mihon-chapter-info">
                                                            <div class="mihon-chapter-title-row">
                                                                <span class="mihon-chapter-title">{ch.title}</span>
                                                                {vol_label.map(|v| view! {
                                                                    <span class="badge">{v}</span>
                                                                })}
                                                                <span class="subtle mono" style="font-size:0.74rem;">
                                                                    {format!("#{}", ch.series_index)}
                                                                </span>
                                                            </div>
                                                            <div class="mihon-chapter-meta-row">
                                                                <span class="badge mihon-page-badge">{progress_lbl}</span>
                                                                {scanlator.map(|sc| view! {
                                                                    <span class="badge mihon-scanlator-badge">{sc}</span>
                                                                })}
                                                                {ch.formats.into_iter().map(|f| view! {
                                                                    <span class="subtle mono" style="font-size:0.72rem;">{f}</span>
                                                                }).collect_view()}
                                                            </div>
                                                        </div>
                                                        <div class="mihon-chapter-actions">
                                                            <button
                                                                type="button"
                                                                class="btn btn-ghost btn-sm"
                                                                disabled=busy
                                                                title="Mark this chapter and all previous chapters read"
                                                                on:click=move |_| run_bulk("mark_previous_read", Some(bid))
                                                            >"Mark Previous Read"</button>
                                                            <button
                                                                type="button"
                                                                class="btn btn-primary btn-sm"
                                                                on:click=move |_| {
                                                                    series_name.set(None);
                                                                    on_open_book.run(bid);
                                                                }
                                                            >"Read"</button>
                                                        </div>
                                                    </div>
                                                }
                                            }).collect_view()}
                                        </div>
                                    </Show>
                                }.into_any()
                            }}
                        </div>
                    </aside>
                </div>
            </Show>
        }
    }

    /// Compact per-book Mihon controls for the Book Details drawer: quick Read/Bookmark toggles,
    /// Category assignment chips, and Open Series Hub CTA.
    #[component]
    pub fn BookMihonControls(
        book_id: i64,
        series_name: Option<String>,
        all_categories: Signal<Vec<MihonCategoryDto>>,
        on_open_series: Callback<String>,
        on_membership_changed: Callback<()>,
    ) -> impl IntoView {
        let state = expect_context::<AppState>();
        let assigned_ids = RwSignal::new(BTreeSet::<i64>::new());
        let is_read = RwSignal::new(false);
        let is_bookmarked = RwSignal::new(false);
        let busy = RwSignal::new(false);
        let error_msg = RwSignal::new(None::<String>);

        let series_for_fetch = series_name.clone();
        Effect::new(move |_| {
            let client = state.client();
            let s_opt = series_for_fetch.clone();
            spawn_local(async move {
                if let Ok(resp) = client.get_book_categories(book_id).await {
                    assigned_ids.set(resp.category_ids.into_iter().collect());
                }
                if let Some(sname) = s_opt
                    && let Ok(series) = client.get_series(&sname).await
                    && let Some(ch) = series.chapters.into_iter().find(|c| c.book_id == book_id)
                {
                    is_read.set(ch.is_read);
                    is_bookmarked.set(ch.is_bookmarked);
                }
            });
        });

        let toggle_cat = move |cat_id: i64| {
            let mut next = assigned_ids.get_untracked();
            if next.contains(&cat_id) {
                next.remove(&cat_id);
            } else {
                next.insert(cat_id);
            }
            let payload: Vec<i64> = next.iter().copied().collect();
            let client = state.client();
            busy.set(true);
            error_msg.set(None);
            spawn_local(async move {
                match client.set_book_categories(book_id, payload).await {
                    Ok(resp) => {
                        assigned_ids.set(resp.category_ids.into_iter().collect());
                        on_membership_changed.run(());
                    }
                    Err(e) => error_msg.set(Some(format!("Could not update categories: {e}"))),
                }
                busy.set(false);
            });
        };

        let update_state = move |next_read: Option<bool>, next_bm: Option<bool>| {
            let client = state.client();
            busy.set(true);
            error_msg.set(None);
            spawn_local(async move {
                match client
                    .post_chapter_state(
                        book_id,
                        &ChapterStateRequestDto {
                            is_read: next_read,
                            is_bookmarked: next_bm,
                            incognito: false,
                            ..Default::default()
                        },
                    )
                    .await
                {
                    Ok(resp) => {
                        if let Some(st) = resp.state {
                            is_read.set(st.is_read);
                            is_bookmarked.set(st.is_bookmarked);
                        } else {
                            if let Some(r) = next_read {
                                is_read.set(r);
                            }
                            if let Some(b) = next_bm {
                                is_bookmarked.set(b);
                            }
                        }
                        if !resp.advanced_trackers.is_empty() {
                            state.push_toast(
                                format!(
                                    "Auto-advanced {} tracker(s)",
                                    resp.advanced_trackers.len()
                                ),
                                ToastKind::Info,
                            );
                        }
                    }
                    Err(e) => error_msg.set(Some(format!("Could not update reading state: {e}"))),
                }
                busy.set(false);
            });
        };

        view! {
            <div class="mihon-book-controls stack" style="gap:10px;">
                <Show when=move || error_msg.get().is_some()>
                    <div class="banner banner-error" role="alert">
                        <span>{move || error_msg.get().unwrap_or_default()}</span>
                    </div>
                </Show>

                <div class="row" style="gap:6px;flex-wrap:wrap;">
                    <button
                        type="button"
                        class=move || if is_read.get() { "btn btn-sm mihon-check-btn is-active" } else { "btn btn-sm mihon-check-btn" }
                        aria-pressed=move || is_read.get().to_string()
                        disabled=busy
                        on:click=move |_| update_state(Some(!is_read.get_untracked()), None)
                    >
                        {move || if is_read.get() { "✓ Read" } else { "○ Mark Read" }}
                    </button>
                    <button
                        type="button"
                        class=move || if is_bookmarked.get() { "btn btn-sm mihon-bookmark-btn is-active" } else { "btn btn-sm mihon-bookmark-btn" }
                        aria-pressed=move || is_bookmarked.get().to_string()
                        disabled=busy
                        on:click=move |_| update_state(None, Some(!is_bookmarked.get_untracked()))
                    >
                        {move || if is_bookmarked.get() { "🔖 Bookmarked" } else { "🏷 Bookmark" }}
                    </button>
                    {series_name.clone().map(|sname| {
                        let s_click = sname.clone();
                        view! {
                            <button
                                type="button"
                                class="btn btn-sm"
                                on:click=move |_| on_open_series.run(s_click.clone())
                            >
                                "📚 Open Series Hub"
                            </button>
                        }
                    })}
                </div>

                <Show when=move || !all_categories.get().is_empty()>
                    <div>
                        <div class="panel-title mb-1">"Categories"</div>
                        <div class="chip-row" role="group" aria-label="Book categories">
                            <For
                                each=move || all_categories.get()
                                key=|c| (c.id, c.name.clone())
                                children=move |cat| {
                                    let cid = cat.id;
                                    let name = cat.name.clone();
                                    view! {
                                        <button
                                            type="button"
                                            class=move || {
                                                if assigned_ids.get().contains(&cid) {
                                                    "chip active"
                                                } else {
                                                    "chip"
                                                }
                                            }
                                            aria-pressed=move || {
                                                if assigned_ids.get().contains(&cid) {
                                                    "true"
                                                } else {
                                                    "false"
                                                }
                                            }
                                            disabled=busy
                                            on:click=move |_| toggle_cat(cid)
                                        >
                                            {name.clone()}
                                        </button>
                                    }
                                }
                            />
                        </div>
                    </div>
                </Show>
            </div>
        }
    }

    /// External tracker binding and progress sync panel (AniList, MAL, Kitsu, MangaUpdates, etc.).
    #[component]
    pub fn TrackerPanel(
        book_id: Signal<i64>,
        #[prop(optional)] series_name: Signal<Option<String>>,
    ) -> impl IntoView {
        let state = expect_context::<AppState>();
        let services = RwSignal::new(Vec::<TrackerServiceDto>::new());
        let trackers = RwSignal::new(Vec::<TrackerLinkDto>::new());
        let loading = RwSignal::new(false);
        let busy = RwSignal::new(false);
        let error_msg = RwSignal::new(None::<String>);

        // Add-tracker form state
        let form_open = RwSignal::new(false);
        let new_service = RwSignal::new(String::new());
        let new_remote_id = RwSignal::new(String::new());
        let new_remote_url = RwSignal::new(String::new());
        let new_status = RwSignal::new("reading".to_string());
        let new_chapter = RwSignal::new(String::new());
        let new_score = RwSignal::new(String::new());

        // Per-tracker edit drafts
        let draft_status = RwSignal::new(BTreeMap::<i64, String>::new());
        let draft_chapter = RwSignal::new(BTreeMap::<i64, String>::new());
        let draft_score = RwSignal::new(BTreeMap::<i64, String>::new());

        let sync_drafts = move |list: &[TrackerLinkDto]| {
            let mut st = BTreeMap::new();
            let mut ch = BTreeMap::new();
            let mut sc = BTreeMap::new();
            for t in list {
                st.insert(t.id, t.status.clone());
                ch.insert(
                    t.id,
                    t.last_chapter_read
                        .map(|v| {
                            if (v - v.round()).abs() < 1e-6 {
                                format!("{:.0}", v.round())
                            } else {
                                format!("{v}")
                            }
                        })
                        .unwrap_or_default(),
                );
                sc.insert(t.id, t.score.map(|v| format!("{v}")).unwrap_or_default());
            }
            draft_status.set(st);
            draft_chapter.set(ch);
            draft_score.set(sc);
        };

        let load_all = move |bid: i64| {
            let client = state.client();
            loading.set(true);
            error_msg.set(None);
            spawn_local(async move {
                if services.get_untracked().is_empty()
                    && let Ok(svc_resp) = client.list_tracker_services().await
                {
                    if new_service.get_untracked().is_empty()
                        && let Some(first) = svc_resp.services.first()
                    {
                        new_service.set(first.key.clone());
                    }
                    services.set(svc_resp.services);
                }
                match client.list_book_trackers(bid).await {
                    Ok(resp) => {
                        sync_drafts(&resp.trackers);
                        trackers.set(resp.trackers);
                    }
                    Err(e) => error_msg.set(Some(format!("Failed to load trackers: {e}"))),
                }
                loading.set(false);
            });
        };

        Effect::new(move |_| {
            let bid = book_id.get();
            if bid > 0 {
                load_all(bid);
            }
        });

        let on_bind = move |ev: leptos::ev::SubmitEvent| {
            ev.prevent_default();
            let bid = book_id.get_untracked();
            let service = new_service.get_untracked().trim().to_string();
            let remote_id = new_remote_id.get_untracked().trim().to_string();
            let raw_url = new_remote_url.get_untracked().trim().to_string();
            if service.is_empty() {
                error_msg.set(Some("Select a tracker service.".to_string()));
                return;
            }
            if remote_id.is_empty() {
                error_msg.set(Some("Enter the remote tracker entry ID.".to_string()));
                return;
            }
            let remote_url = if raw_url.is_empty() {
                None
            } else if let Some(safe) = safe_tracker_url(Some(&raw_url)) {
                Some(safe)
            } else {
                error_msg.set(Some("Remote URL must start with https:// and contain a valid host.".to_string()));
                return;
            };
            let last_chapter_read = match parse_optional_f64(&new_chapter.get_untracked()) {
                Ok(v) => v,
                Err(msg) => {
                    error_msg.set(Some(msg));
                    return;
                }
            };
            let score = match parse_optional_f64(&new_score.get_untracked()) {
                Ok(v) => v,
                Err(msg) => {
                    error_msg.set(Some(msg));
                    return;
                }
            };
            let client = state.client();
            let req = CreateTrackerLinkRequestDto {
                service,
                remote_id,
                remote_url,
                remote_title: series_name.get_untracked(),
                status: Some(new_status.get_untracked()),
                score,
                last_chapter_read,
                total_chapters: None,
                started_at: None,
                finished_at: None,
            };
            busy.set(true);
            error_msg.set(None);
            spawn_local(async move {
                match client.create_book_tracker(bid, &req).await {
                    Ok(linked) => {
                        new_remote_id.set(String::new());
                        new_remote_url.set(String::new());
                        new_chapter.set(String::new());
                        new_score.set(String::new());
                        form_open.set(false);
                        state.push_toast(
                            format!("Linked tracker {}", linked.service),
                            ToastKind::Ok,
                        );
                        load_all(bid);
                    }
                    Err(e) => error_msg.set(Some(format!("Could not bind tracker: {e}"))),
                }
                busy.set(false);
            });
        };

        let on_update = move |tid: i64| {
            let bid = book_id.get_untracked();
            let status = draft_status.get_untracked().get(&tid).cloned();
            let last_ch = match parse_optional_f64(
                draft_chapter
                    .get_untracked()
                    .get(&tid)
                    .map(String::as_str)
                    .unwrap_or(""),
            ) {
                Ok(v) => v,
                Err(msg) => {
                    error_msg.set(Some(msg));
                    return;
                }
            };
            let score_parsed = match parse_optional_f64(
                draft_score
                    .get_untracked()
                    .get(&tid)
                    .map(String::as_str)
                    .unwrap_or(""),
            ) {
                Ok(v) => v,
                Err(msg) => {
                    error_msg.set(Some(msg));
                    return;
                }
            };
            let client = state.client();
            busy.set(true);
            error_msg.set(None);
            spawn_local(async move {
                match client
                    .update_book_tracker(
                        bid,
                        tid,
                        &UpdateTrackerLinkRequestDto {
                            status,
                            score: Some(score_parsed),
                            last_chapter_read: last_ch,
                            ..Default::default()
                        },
                    )
                    .await
                {
                    Ok(_) => {
                        state.push_toast("Tracker progress updated", ToastKind::Ok);
                        load_all(bid);
                    }
                    Err(e) => error_msg.set(Some(format!("Could not update tracker: {e}"))),
                }
                busy.set(false);
            });
        };

        let on_delete = move |tid: i64, svc: String| {
            let bid = book_id.get_untracked();
            let client = state.client();
            busy.set(true);
            error_msg.set(None);
            spawn_local(async move {
                match client.delete_book_tracker(bid, tid).await {
                    Ok(_) => {
                        state.push_toast(format!("Unlinked tracker {svc}"), ToastKind::Ok);
                        load_all(bid);
                    }
                    Err(e) => error_msg.set(Some(format!("Could not unlink tracker: {e}"))),
                }
                busy.set(false);
            });
        };

        view! {
            <section class="mihon-tracker-panel stack" style="gap:8px;" aria-label="External trackers">
                <div class="row-between">
                    <div>
                        <div class="panel-title">"Trackers"</div>
                        {move || series_name.get().map(|s| view! {
                            <div class="subtle" style="font-size:0.78rem;">{format!("Series: {s}")}</div>
                        })}
                    </div>
                    <button
                        type="button"
                        class="btn btn-sm"
                        on:click=move |_| form_open.update(|v| *v = !*v)
                    >
                        {move || if form_open.get() { "Cancel" } else { "+ Link Tracker" }}
                    </button>
                </div>

                <Show when=move || error_msg.get().is_some()>
                    <div class="banner banner-error" role="alert">
                        <span>{move || error_msg.get().unwrap_or_default()}</span>
                    </div>
                </Show>

                <Show when=move || form_open.get()>
                    <form class="card mihon-tracker-form stack" style="gap:8px;padding:10px;" on:submit=on_bind>
                        <div class="row" style="gap:8px;flex-wrap:wrap;">
                            <div class="field" style="flex:1;min-width:120px;">
                                <label>"Service"</label>
                                <select
                                    class="select"
                                    aria-label="Tracker service"
                                    prop:value=new_service
                                    on:change=move |ev| new_service.set(event_target_value(&ev))
                                >
                                    <For
                                        each=move || services.get()
                                        key=|s| s.key.clone()
                                        children=|s| view! {
                                            <option value=s.key.clone()>{s.display_name}</option>
                                        }
                                    />
                                </select>
                            </div>
                            <div class="field" style="flex:1;min-width:120px;">
                                <label>"Remote ID"</label>
                                <input
                                    type="text"
                                    class="input input-sm"
                                    placeholder="e.g. 12345"
                                    aria-label="Remote tracker ID"
                                    prop:value=new_remote_id
                                    on:input=move |ev| new_remote_id.set(event_target_value(&ev))
                                />
                            </div>
                        </div>
                        <div class="field">
                            <label>"Remote URL (optional, https://)"</label>
                            <input
                                type="url"
                                class="input input-sm"
                                placeholder="https://anilist.co/manga/…"
                                aria-label="Remote tracker URL"
                                prop:value=new_remote_url
                                on:input=move |ev| new_remote_url.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="row" style="gap:8px;flex-wrap:wrap;">
                            <div class="field" style="flex:1;min-width:110px;">
                                <label>"Status"</label>
                                <select
                                    class="select"
                                    aria-label="Tracker status"
                                    prop:value=new_status
                                    on:change=move |ev| new_status.set(event_target_value(&ev))
                                >
                                    {TRACKER_STATUSES.iter().map(|(k, lbl)| view! {
                                        <option value=*k>{*lbl}</option>
                                    }).collect_view()}
                                </select>
                            </div>
                            <div class="field" style="width:90px;">
                                <label>"Chapter"</label>
                                <input
                                    type="number"
                                    step="0.5"
                                    min="0"
                                    class="input input-sm"
                                    aria-label="Last chapter read"
                                    prop:value=new_chapter
                                    on:input=move |ev| new_chapter.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="field" style="width:80px;">
                                <label>"Score"</label>
                                <input
                                    type="number"
                                    step="0.5"
                                    min="0"
                                    class="input input-sm"
                                    aria-label="Tracker score"
                                    prop:value=new_score
                                    on:input=move |ev| new_score.set(event_target_value(&ev))
                                />
                            </div>
                        </div>
                        <div>
                            <button type="submit" class="btn btn-primary btn-sm" disabled=busy>
                                {move || if busy.get() { "Binding…" } else { "Bind Tracker" }}
                            </button>
                        </div>
                    </form>
                </Show>

                <Show when=move || loading.get() && trackers.get().is_empty()>
                    <div class="subtle">"Loading trackers…"</div>
                </Show>

                <Show when=move || !loading.get() && trackers.get().is_empty()>
                    <div class="subtle">"No external trackers linked yet."</div>
                </Show>

                <div class="mihon-tracker-list stack" style="gap:8px;">
                    <For
                        each=move || trackers.get()
                        key=|t| (t.id, t.updated_at.clone().unwrap_or_default())
                        children=move |tr| {
                            let tid = tr.id;
                            let svc_key = tr.service.clone();
                            let svc_label = services
                                .get_untracked()
                                .into_iter()
                                .find(|s| s.key == svc_key)
                                .map(|s| s.display_name)
                                .unwrap_or_else(|| svc_key.clone());
                            let safe_url = resolve_tracker_link_url(
                                &tr.service,
                                &tr.remote_id,
                                tr.remote_url.as_deref(),
                            );
                            let progress_text =
                                format_tracker_progress(tr.last_chapter_read, tr.total_chapters);
                            let total_suffix = tr
                                .total_chapters
                                .filter(|&t| t > 0)
                                .map(|t| format!("/ {t}"))
                                .unwrap_or_else(|| "/ —".to_string());
                            let status_lbl = tracker_status_label(&tr.status);
                            let remote_title = tr.remote_title.clone().filter(|s| !s.trim().is_empty());
                            view! {
                                <div class="mihon-tracker-card">
                                    <div class="row-between" style="gap:8px;flex-wrap:wrap;">
                                        <div class="row" style="gap:6px;flex-wrap:wrap;align-items:center;">
                                            <span class="badge mihon-tracker-badge">{svc_label}</span>
                                            <span class="badge">{status_lbl}</span>
                                            <span class="mono subtle" style="font-size:0.78rem;">{progress_text}</span>
                                            {safe_url.map(|u| view! {
                                                <a
                                                    href=u
                                                    target="_blank"
                                                    rel="noopener noreferrer"
                                                    class="mihon-tracker-link"
                                                >"↗ Open"</a>
                                            })}
                                        </div>
                                        <button
                                            type="button"
                                            class="btn btn-ghost btn-sm"
                                            aria-label=format!("Unlink {svc_key} tracker")
                                            disabled=busy
                                            on:click=move |_| on_delete(tid, svc_key.clone())
                                        >"Unlink"</button>
                                    </div>
                                    {remote_title.map(|t| view! {
                                        <div class="subtle" style="font-size:0.8rem;">{t}</div>
                                    })}
                                    <div class="mihon-tracker-edit-row">
                                        <select
                                            class="select"
                                            aria-label="Update tracker status"
                                            prop:value=move || {
                                                draft_status
                                                    .get()
                                                    .get(&tid)
                                                    .cloned()
                                                    .unwrap_or_else(|| tr.status.clone())
                                            }
                                            on:change=move |ev| {
                                                let v = event_target_value(&ev);
                                                draft_status.update(|m| {
                                                    m.insert(tid, v);
                                                });
                                            }
                                        >
                                            {TRACKER_STATUSES.iter().map(|(k, lbl)| view! {
                                                <option value=*k>{*lbl}</option>
                                            }).collect_view()}
                                        </select>
                                        <div class="row" style="gap:4px;align-items:center;">
                                            <input
                                                type="number"
                                                step="0.5"
                                                min="0"
                                                class="input input-sm mihon-tracker-num"
                                                aria-label="Chapter progress"
                                                prop:value=move || {
                                                    draft_chapter
                                                        .get()
                                                        .get(&tid)
                                                        .cloned()
                                                        .unwrap_or_default()
                                                }
                                                on:input=move |ev| {
                                                    let v = event_target_value(&ev);
                                                    draft_chapter.update(|m| {
                                                        m.insert(tid, v);
                                                    });
                                                }
                                            />
                                            <span class="subtle mono" style="font-size:0.78rem;">{total_suffix}</span>
                                        </div>
                                        <input
                                            type="number"
                                            step="0.5"
                                            min="0"
                                            class="input input-sm mihon-tracker-num"
                                            placeholder="Score"
                                            aria-label="Score"
                                            prop:value=move || {
                                                draft_score
                                                    .get()
                                                    .get(&tid)
                                                    .cloned()
                                                    .unwrap_or_default()
                                            }
                                            on:input=move |ev| {
                                                let v = event_target_value(&ev);
                                                draft_score.update(|m| {
                                                    m.insert(tid, v);
                                                });
                                            }
                                        />
                                        <button
                                            type="button"
                                            class="btn btn-sm btn-primary"
                                            disabled=busy
                                            on:click=move |_| on_update(tid)
                                        >"Save"</button>
                                    </div>
                                </div>
                            }
                        }
                    />
                </div>
            </section>
        }
    }

    /// Settings panel for Mihon Local Source scanning/importing and JSON backup export/restore.
    #[component]
    pub fn MihonLocalImportPanel() -> impl IntoView {
        let state = expect_context::<AppState>();
        let source_dir = RwSignal::new(String::new());
        let pack_loose_dir = RwSignal::new(String::new());
        let dry_run = RwSignal::new(true);
        let import_busy = RwSignal::new(false);
        let import_error = RwSignal::new(None::<String>);
        let import_result = RwSignal::new(None::<ImportMihonLocalResponseDto>);

        let backup_busy = RwSignal::new(false);
        let backup_error = RwSignal::new(None::<String>);
        let restore_json = RwSignal::new(String::new());
        let restore_result = RwSignal::new(None::<MihonRestoreResponseDto>);

        let on_import = move |ev: leptos::ev::SubmitEvent| {
            ev.prevent_default();
            let dir = source_dir.get_untracked().trim().to_string();
            if dir.is_empty() {
                import_error.set(Some("Enter a Mihon local source directory path.".to_string()));
                return;
            }
            let loose = {
                let s = pack_loose_dir.get_untracked().trim().to_string();
                if s.is_empty() { None } else { Some(s) }
            };
            let req = ImportMihonLocalRequestDto {
                source_dir: dir,
                dry_run: dry_run.get_untracked(),
                pack_loose_dir: loose,
            };
            let client = state.client();
            import_busy.set(true);
            import_error.set(None);
            import_result.set(None);
            spawn_local(async move {
                match client.import_mihon_local(&req).await {
                    Ok(resp) => {
                        let summary = format_import_summary(&resp);
                        import_result.set(Some(resp));
                        state.push_toast(summary, ToastKind::Ok);
                        state.request_library_refresh();
                    }
                    Err(e) => import_error.set(Some(format!("Mihon local import failed: {e}"))),
                }
                import_busy.set(false);
            });
        };

        let on_export_backup = move |_| {
            let client = state.client();
            backup_busy.set(true);
            backup_error.set(None);
            spawn_local(async move {
                match client.export_mihon_backup().await {
                    Ok(bundle) => match serde_json::to_string_pretty(&bundle) {
                        Ok(json) => {
                            let ok = trigger_binary_download(
                                "mihon-backup.json",
                                "application/json",
                                json.as_bytes(),
                            );
                            if ok {
                                state.push_toast("Exported mihon-backup.json", ToastKind::Ok);
                            } else {
                                backup_error.set(Some(
                                    "Browser download unavailable; copy JSON manually."
                                        .to_string(),
                                ));
                            }
                        }
                        Err(e) => {
                            backup_error.set(Some(format!("Failed serializing backup: {e}")))
                        }
                    },
                    Err(e) => backup_error.set(Some(format!("Backup export failed: {e}"))),
                }
                backup_busy.set(false);
            });
        };

        let on_file_selected = move |ev: leptos::ev::Event| {
            let Some(input) = ev
                .target()
                .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
            else {
                return;
            };
            let Some(files) = input.files() else {
                return;
            };
            let Some(file) = files.get(0) else {
                return;
            };
            let Ok(reader) = FileReader::new() else {
                backup_error.set(Some("FileReader API unavailable.".to_string()));
                return;
            };
            let reader_clone = reader.clone();
            let onload = Closure::wrap(Box::new(move |_e: web_sys::ProgressEvent| {
                if let Ok(result) = reader_clone.result()
                    && let Some(text) = result.as_string()
                {
                    restore_json.set(text);
                    backup_error.set(None);
                }
            }) as Box<dyn FnMut(_)>);
            reader.set_onload(Some(onload.as_ref().unchecked_ref()));
            let _ = reader.read_as_text(&file);
            onload.forget();
        };

        let on_restore_backup = move |_| {
            let raw = restore_json.get_untracked();
            let bundle = match parse_mihon_backup_json(&raw) {
                Ok(b) => b,
                Err(msg) => {
                    backup_error.set(Some(msg));
                    return;
                }
            };
            let client = state.client();
            backup_busy.set(true);
            backup_error.set(None);
            restore_result.set(None);
            spawn_local(async move {
                match client.restore_mihon_backup(&bundle).await {
                    Ok(resp) => {
                        state.push_toast(
                            format!(
                                "Restored {} categories, {} chapter states, {} trackers",
                                resp.restored_categories,
                                resp.restored_chapter_states,
                                resp.restored_trackers
                            ),
                            ToastKind::Ok,
                        );
                        restore_result.set(Some(resp));
                        state.request_library_refresh();
                    }
                    Err(e) => backup_error.set(Some(format!("Backup restore failed: {e}"))),
                }
                backup_busy.set(false);
            });
        };

        view! {
            <section id="mihon-ecosystem" class="card col-12 stack" aria-labelledby="mihon-ecosystem-heading">
                <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                    <div>
                        <h2 id="mihon-ecosystem-heading" class="panel-title">
                            "Mihon Local Source & Ecosystem Backup"
                        </h2>
                        <div class="subtle">
                            "Scan a Mihon/Tachiyomi local source directory (with details.json & ComicInfo.xml) or export/restore categories, chapter progress, bookmarks, and tracker links as JSON."
                        </div>
                    </div>
                </div>

                <form class="stack" style="gap:10px;" on:submit=on_import>
                    <h3 style="margin:0;font-size:0.98rem;">"1. Scan / Import Mihon Local Source"</h3>
                    <Show when=move || import_error.get().is_some()>
                        <div class="banner banner-error" role="alert">
                            <span>{move || import_error.get().unwrap_or_default()}</span>
                        </div>
                    </Show>
                    <div class="row" style="gap:10px;flex-wrap:wrap;">
                        <div class="field" style="flex:2;min-width:220px;">
                            <label for="mihon-source-dir">"Local Source Directory"</label>
                            <input
                                id="mihon-source-dir"
                                type="text"
                                class="input"
                                placeholder="/path/to/mihon/local"
                                prop:value=source_dir
                                on:input=move |ev| source_dir.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field" style="flex:1;min-width:180px;">
                            <label for="mihon-pack-loose-dir">"Loose Chapters Dir (optional)"</label>
                            <input
                                id="mihon-pack-loose-dir"
                                type="text"
                                class="input"
                                placeholder="Optional CBZ pack target"
                                prop:value=pack_loose_dir
                                on:input=move |ev| pack_loose_dir.set(event_target_value(&ev))
                            />
                        </div>
                    </div>
                    <div class="row" style="gap:12px;flex-wrap:wrap;align-items:center;">
                        <label class="row" style="gap:6px;cursor:pointer;">
                            <input
                                type="checkbox"
                                prop:checked=dry_run
                                on:change=move |ev| dry_run.set(event_target_checked(&ev))
                            />
                            <span>"Dry Run (preview without modifying library)"</span>
                        </label>
                        <button type="submit" class="btn btn-primary btn-sm" disabled=import_busy>
                            {move || if import_busy.get() {
                                "Scanning…"
                            } else {
                                "Scan / Import Mihon Local Source"
                            }}
                        </button>
                    </div>
                    <Show when=move || import_result.get().is_some()>
                        {move || {
                            let r = import_result.get().unwrap_or_default();
                            view! {
                                <div class="banner banner-ok" role="status" style="flex-direction:column;align-items:flex-start;gap:4px;">
                                    <strong>{format_import_summary(&r)}</strong>
                                    {(!r.errors.is_empty()).then(|| view! {
                                        <ul style="margin:4px 0 0;padding-left:18px;font-size:0.84rem;">
                                            {r.errors.into_iter().map(|err| view! { <li>{err}</li> }).collect_view()}
                                        </ul>
                                    })}
                                </div>
                            }
                        }}
                    </Show>
                </form>

                <div class="mihon-backup-divider" role="separator"></div>

                <div class="stack" style="gap:10px;">
                    <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                        <h3 style="margin:0;font-size:0.98rem;">"2. Mihon Backup Export & Restore (JSON)"</h3>
                        <button
                            type="button"
                            class="btn btn-sm"
                            disabled=backup_busy
                            on:click=on_export_backup
                        >
                            {move || if backup_busy.get() { "Working…" } else { "Export Mihon Backup (JSON)" }}
                        </button>
                    </div>
                    <Show when=move || backup_error.get().is_some()>
                        <div class="banner banner-error" role="alert">
                            <span>{move || backup_error.get().unwrap_or_default()}</span>
                        </div>
                    </Show>
                    <div class="field">
                        <label for="mihon-backup-file">"Load Backup JSON File"</label>
                        <input
                            id="mihon-backup-file"
                            type="file"
                            accept=".json,application/json"
                            class="input input-sm"
                            on:change=on_file_selected
                        />
                    </div>
                    <div class="field">
                        <label for="mihon-backup-json">"Backup JSON Payload"</label>
                        <textarea
                            id="mihon-backup-json"
                            class="textarea mono"
                            rows="5"
                            placeholder="Paste exported mihon-backup.json content here…"
                            prop:value=restore_json
                            on:input=move |ev| restore_json.set(event_target_value(&ev))
                        />
                    </div>
                    <div>
                        <button
                            type="button"
                            class="btn btn-primary btn-sm"
                            disabled=backup_busy
                            on:click=on_restore_backup
                        >
                            "Restore Mihon Backup (JSON)"
                        </button>
                    </div>
                    <Show when=move || restore_result.get().is_some()>
                        {move || {
                            let r = restore_result.get().unwrap_or_default();
                            view! {
                                <div class="banner banner-ok" role="status">
                                    <span>{format!(
                                        "Restored {} categories · {} book links · {} chapter states · {} trackers · {} overrides",
                                        r.restored_categories,
                                        r.restored_book_categories,
                                        r.restored_chapter_states,
                                        r.restored_trackers,
                                        r.restored_overrides
                                    )}</span>
                                </div>
                            }
                        }}
                    </Show>
                </div>
            </section>
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub use ui::{
    BookMihonControls, CategoryManagerModal, CategoryTabsBar, MihonLocalImportPanel,
    SeriesHubDrawer, TrackerPanel,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn cat(id: i64, name: &str, sort_order: i64) -> MihonCategoryDto {
        MihonCategoryDto {
            id,
            name: name.to_string(),
            sort_order,
            flags: 0,
            book_count: 0,
        }
    }

    #[test]
    fn safe_tracker_url_accepts_https_and_rejects_unsafe_schemes() {
        assert_eq!(
            safe_tracker_url(Some("https://anilist.co/manga/30013")),
            Some("https://anilist.co/manga/30013".to_string())
        );
        assert_eq!(
            safe_tracker_url(Some("  HTTPS://myanimelist.net/manga/13  ")),
            Some("HTTPS://myanimelist.net/manga/13".to_string())
        );
        assert_eq!(safe_tracker_url(None), None);
        assert_eq!(safe_tracker_url(Some("   ")), None);
        assert_eq!(safe_tracker_url(Some("http://anilist.co/manga/1")), None);
        assert_eq!(safe_tracker_url(Some("javascript:alert(1)")), None);
        assert_eq!(safe_tracker_url(Some("data:text/html,hi")), None);
        assert_eq!(safe_tracker_url(Some("https://")), None);
        assert_eq!(safe_tracker_url(Some("https:///path")), None);
        assert_eq!(safe_tracker_url(Some("https://evil.com/a b")), None);
    }

    #[test]
    fn resolve_tracker_link_url_auto_links_known_services() {
        assert_eq!(
            resolve_tracker_link_url("anilist", "30013", None),
            Some("https://anilist.co/manga/30013".to_string())
        );
        assert_eq!(
            resolve_tracker_link_url("MAL", "13", Some("   ")),
            Some("https://myanimelist.net/manga/13".to_string())
        );
        assert_eq!(
            resolve_tracker_link_url("myanimelist", "2", None),
            Some("https://myanimelist.net/manga/2".to_string())
        );
        assert_eq!(
            resolve_tracker_link_url("kitsu", "1234", Some("")),
            Some("https://kitsu.io/manga/1234".to_string())
        );
        assert_eq!(
            resolve_tracker_link_url("mangaupdates", "abc123", None),
            Some("https://www.mangaupdates.com/series/abc123".to_string())
        );
        assert_eq!(
            resolve_tracker_link_url("shikimori", "99", None),
            Some("https://shikimori.one/mangas/99".to_string())
        );
        // Explicit safe URL wins over template
        assert_eq!(
            resolve_tracker_link_url("anilist", "1", Some("https://anilist.co/manga/999")),
            Some("https://anilist.co/manga/999".to_string())
        );
        // Explicit unsafe URL is rejected rather than overwritten
        assert_eq!(
            resolve_tracker_link_url("anilist", "1", Some("javascript:alert(1)")),
            None
        );
        assert_eq!(
            resolve_tracker_link_url("anilist", "1", Some("http://anilist.co/manga/1")),
            None
        );
        // Unknown service or unsafe remote_id returns None
        assert_eq!(resolve_tracker_link_url("komga", "42", None), None);
        assert_eq!(resolve_tracker_link_url("anilist", "", None), None);
        assert_eq!(resolve_tracker_link_url("anilist", "12/../../evil", None), None);
        assert_eq!(resolve_tracker_link_url("anilist", "12?x=1", None), None);
        assert_eq!(resolve_tracker_link_url("anilist", "12 34", None), None);
    }

    #[test]
    fn progress_and_status_helpers_format_cleanly() {
        assert_eq!(format_tracker_progress(Some(12.0), Some(24)), "12 / 24");
        assert_eq!(format_tracker_progress(Some(12.5), None), "12.5 / —");
        assert_eq!(format_tracker_progress(None, Some(10)), "0 / 10");
        assert_eq!(format_chapter_page_progress(5, 20), "p. 5 / 20");
        assert_eq!(format_chapter_page_progress(25, 20), "p. 20 / 20");
        assert_eq!(format_chapter_page_progress(0, 0), "—");
        assert_eq!(tracker_status_label("plan_to_read"), "Plan to Read");
        assert_eq!(tracker_status_label("REREADING"), "Rereading");
        assert_eq!(tracker_status_label("other"), "Unknown");
    }

    #[test]
    fn category_filtering_and_reordering_helpers() {
        let items = vec![10i64, 20, 30, 40];
        let members: BTreeSet<i64> = [20, 40].into_iter().collect();
        assert_eq!(
            filter_books_by_category_ids(items.clone(), None, &members, |x| *x),
            vec![10, 20, 30, 40]
        );
        assert_eq!(
            filter_books_by_category_ids(items, Some(3), &members, |x| *x),
            vec![20, 40]
        );

        let mut list = vec![cat(3, "Zeta", 2), cat(1, "Alpha", 0), cat(2, "Beta", 0)];
        sort_categories_for_display(&mut list);
        assert_eq!(
            list.iter().map(|c| c.id).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );

        // Equal sort_order falls back to distinct indices
        assert_eq!(
            compute_reordered_categories(&list, 1, true),
            Some(((2, 0), (1, 1)))
        );
        // Distinct sort_order swaps directly
        assert_eq!(
            compute_reordered_categories(&list, 1, false),
            Some(((2, 2), (3, 0)))
        );
        assert_eq!(compute_reordered_categories(&list, 0, true), None);
        assert_eq!(compute_reordered_categories(&list, 2, false), None);
    }

    #[test]
    fn backup_json_parser_and_import_summary() {
        assert!(parse_mihon_backup_json("   ").is_err());
        assert!(parse_mihon_backup_json("{invalid").is_err());
        let ok = parse_mihon_backup_json(r#"{"schema_version":1,"categories":[]}"#).unwrap();
        assert_eq!(ok.schema_version, 1);

        let summary = format_import_summary(&ImportMihonLocalResponseDto {
            series_count: 2,
            chapter_count: 14,
            packed_count: 1,
            imported_count: 14,
            skipped_count: 0,
            dry_run: true,
            errors: Vec::new(),
        });
        assert!(summary.contains("Dry run"));
        assert!(summary.contains("2 series"));
        assert!(summary.contains("14 chapter(s)"));
    }
}
