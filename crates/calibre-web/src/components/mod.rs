//! Reusable UI shell, navigation, accessibility controls, glossary tooltips, badges,
//! progress bars, stars, and toast notifications.

pub mod a11y;
pub mod comic_model;
#[cfg(target_arch = "wasm32")]
pub mod comic_reader;
pub mod glossary;
pub mod mihon_panels;
#[cfg(target_arch = "wasm32")]
pub mod voice_clone;

pub use a11y::{
    A11yPreferences, KEY_A11Y_PREFS, SPEECH_RATE_MAX, SPEECH_RATE_MIN, UI_SCALE_STEPS,
    snap_ui_scale,
};
pub use glossary::{GLOSSARY, GlossaryEntry, lookup_glossary};

#[cfg(target_arch = "wasm32")]
pub use a11y::{
    A11yQuickBar, HelpTip, KeyboardShortcutsDialog, LanguagePicker, LiveAnnouncer, LiveRegions,
    apply_a11y_dom, load_a11y_prefs, pause_speaking, resume_speaking, save_a11y_prefs, speak_text,
    speak_text_with_onend, stop_speaking, use_focus_trap,
};
#[cfg(target_arch = "wasm32")]
pub use comic_reader::ComicReader;
#[cfg(target_arch = "wasm32")]
pub use mihon_panels::{
    BookMihonControls, CategoryManagerModal, CategoryTabsBar, MihonLocalImportPanel,
    SeriesHubDrawer, TrackerPanel,
};
#[cfg(target_arch = "wasm32")]
pub use voice_clone::VoiceCloneWizard;

/// Pure host-testable shell state models, theme resolution, reading progress index,
/// reading session streak logic, and mini-player payload contracts.
pub mod shell_model {
    use std::collections::BTreeMap;

    use chrono::NaiveDate;
    use serde::{Deserialize, Serialize};

    pub const KEY_SIDEBAR_COLLAPSED: &str = "calibre_web_sidebar_collapsed";
    pub const KEY_EINK_MODE: &str = "genesis_eink_mode";
    pub const KEY_READING_INDEX: &str = "calibre_web_reading_index";
    pub const KEY_READING_STATS: &str = "calibre_web_reading_stats";
    pub const READING_INDEX_MAX: usize = 40;

    /// Resolves a stored theme preference (`"dark"`, `"light"`, or `"auto"`) to `"dark"` or `"light"`.
    pub fn resolve_effective_theme(pref: &str, prefers_dark: bool) -> &'static str {
        match pref.trim().to_ascii_lowercase().as_str() {
            "light" => "light",
            "dark" => "dark",
            _ => {
                if prefers_dark {
                    "dark"
                } else {
                    "light"
                }
            }
        }
    }

    /// Cycles theme preference: `dark` -> `light` -> `auto` -> `dark`.
    pub fn next_theme_preference(pref: &str) -> &'static str {
        match pref.trim().to_ascii_lowercase().as_str() {
            "dark" => "light",
            "light" => "auto",
            _ => "dark",
        }
    }

    /// Shared per-book reading progress entry stored in `localStorage` under `KEY_READING_INDEX`.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct ReadingProgressRecord {
        pub book_id: i64,
        pub chapter_index: usize,
        pub chapter_title: String,
        pub passage_idx: usize,
        pub percent: f64,
        pub eta_label: String,
        pub updated_at_ms: i64,
        pub finished: bool,
    }

    /// Inserts or updates a reading progress record, capping the map to the
    /// [`READING_INDEX_MAX`] most recently updated entries.
    pub fn upsert_reading_progress(
        map: &mut BTreeMap<i64, ReadingProgressRecord>,
        rec: ReadingProgressRecord,
    ) {
        map.insert(rec.book_id, rec);
        if map.len() > READING_INDEX_MAX {
            let mut entries: Vec<(i64, i64)> = map
                .iter()
                .map(|(&id, r)| (id, r.updated_at_ms))
                .collect();
            entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
            for (drop_id, _) in entries.into_iter().skip(READING_INDEX_MAX) {
                map.remove(&drop_id);
            }
        }
    }

    /// Local reading session counters and streak persisted under `KEY_READING_STATS`.
    #[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
    pub struct ReadingSessionStats {
        pub today_date: String,
        pub today_seconds: u64,
        pub today_passages: u64,
        pub total_seconds: u64,
        pub streak_days: u32,
        pub last_read_date: String,
    }

    /// Advances daily reading counters and streak for `today_iso` (`YYYY-MM-DD`).
    ///
    /// Rolls daily totals when `today_date != today_iso`. When reading activity is recorded
    /// (`add_secs > 0 || add_passages > 0`), increments the streak if `last_read_date` is
    /// yesterday, keeps the current streak if already read today, or resets it to `1`.
    pub fn advance_reading_streak(
        stats: &mut ReadingSessionStats,
        today_iso: &str,
        add_secs: u64,
        add_passages: u64,
    ) {
        if stats.today_date != today_iso {
            stats.today_date = today_iso.to_string();
            stats.today_seconds = 0;
            stats.today_passages = 0;
        }
        stats.today_seconds = stats.today_seconds.saturating_add(add_secs);
        stats.today_passages = stats.today_passages.saturating_add(add_passages);
        stats.total_seconds = stats.total_seconds.saturating_add(add_secs);

        if add_secs == 0 && add_passages == 0 {
            return;
        }

        if stats.last_read_date == today_iso {
            if stats.streak_days == 0 {
                stats.streak_days = 1;
            }
            return;
        }

        let is_consecutive = NaiveDate::parse_from_str(today_iso, "%Y-%m-%d")
            .ok()
            .and_then(|today| today.pred_opt())
            .zip(NaiveDate::parse_from_str(&stats.last_read_date, "%Y-%m-%d").ok())
            .is_some_and(|(yesterday, last)| yesterday == last);

        if is_consecutive {
            stats.streak_days = stats.streak_days.saturating_add(1);
        } else {
            stats.streak_days = 1;
        }
        stats.last_read_date = today_iso.to_string();
    }

    /// Handoff payload for the persistent global mini-player bar.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct MiniPlayerTrack {
        pub book_id: i64,
        pub book_title: String,
        pub chapter_title: String,
        pub audio_url: String,
        pub current_secs: f64,
        pub duration_secs: f64,
        pub playback_rate: f64,
        pub playing: bool,
    }

    /// Returns a concise display name for the active desktop library path.
    pub fn library_display_name(path: Option<&str>) -> String {
        let Some(raw) = path.map(str::trim).filter(|s| !s.is_empty()) else {
            return "Genesis Library".to_string();
        };
        let trimmed = raw.trim_end_matches(['/', '\\']);
        trimmed
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("Genesis Library")
            .to_string()
    }

    /// Responsive viewport width tier for desktop, wide, and ultrawide shell adaptation.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub enum ViewportTier {
        Compact,
        #[default]
        Standard,
        Wide,
        Ultrawide,
    }

    impl ViewportTier {
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Compact => "compact",
                Self::Standard => "standard",
                Self::Wide => "wide",
                Self::Ultrawide => "ultrawide",
            }
        }

        pub const fn display_label(self) -> &'static str {
            match self {
                Self::Compact => "Compact",
                Self::Standard => "Standard",
                Self::Wide => "Wide",
                Self::Ultrawide => "Ultrawide",
            }
        }

        pub const fn is_wide_or_ultrawide(self) -> bool {
            matches!(self, Self::Wide | Self::Ultrawide)
        }

        pub const fn is_ultrawide(self) -> bool {
            matches!(self, Self::Ultrawide)
        }
    }

    /// Classifies a viewport width in CSS pixels into a [`ViewportTier`].
    /// Non-finite widths default to [`ViewportTier::Standard`].
    pub fn classify_viewport_width(px: f64) -> ViewportTier {
        if !px.is_finite() {
            return ViewportTier::Standard;
        }
        if px < 1024.0 {
            ViewportTier::Compact
        } else if px < 1680.0 {
            ViewportTier::Standard
        } else if px < 2160.0 {
            ViewportTier::Wide
        } else {
            ViewportTier::Ultrawide
        }
    }

    /// Responsive device class for phone, tablet, desktop, and ultrawide layouts.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub enum DeviceClass {
        Phone,
        Tablet,
        #[default]
        Desktop,
        Ultrawide,
    }

    impl DeviceClass {
        /// Classifies a viewport width in CSS pixels into a [`DeviceClass`].
        /// Non-finite widths (`NaN`, `INFINITY`, `NEG_INFINITY`) default to [`DeviceClass::Desktop`].
        pub fn from_width(width: f64) -> Self {
            if !width.is_finite() {
                return Self::Desktop;
            }
            if width < 768.0 {
                Self::Phone
            } else if width <= 1180.0 {
                Self::Tablet
            } else if width < 2160.0 {
                Self::Desktop
            } else {
                Self::Ultrawide
            }
        }

        pub const fn as_attr(self) -> &'static str {
            match self {
                Self::Phone => "phone",
                Self::Tablet => "tablet",
                Self::Desktop => "desktop",
                Self::Ultrawide => "ultrawide",
            }
        }

        pub const fn is_touch_layout(self) -> bool {
            matches!(self, Self::Phone | Self::Tablet)
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TapZoneAction {
        PrevPage,
        ToggleHud,
        NextPage,
    }

    /// Classifies a horizontal tap position within the reader surface (`x_frac` in `0.0..=1.0`).
    /// Non-finite values toggle the HUD; left `< 0.25` and right `> 0.75` flip when `rtl ^ left_handed`.
    pub fn classify_reader_tap_zone(
        x_frac: f64,
        rtl: bool,
        left_handed: bool,
    ) -> TapZoneAction {
        if !x_frac.is_finite() {
            return TapZoneAction::ToggleHud;
        }
        let flipped = rtl ^ left_handed;
        let (left_action, right_action) = if flipped {
            (TapZoneAction::NextPage, TapZoneAction::PrevPage)
        } else {
            (TapZoneAction::PrevPage, TapZoneAction::NextPage)
        };
        if x_frac < 0.25 {
            left_action
        } else if x_frac > 0.75 {
            right_action
        } else {
            TapZoneAction::ToggleHud
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn theme_resolution_and_cycle() {
            assert_eq!(resolve_effective_theme("dark", false), "dark");
            assert_eq!(resolve_effective_theme("dark", true), "dark");
            assert_eq!(resolve_effective_theme("light", false), "light");
            assert_eq!(resolve_effective_theme("light", true), "light");
            assert_eq!(resolve_effective_theme("auto", true), "dark");
            assert_eq!(resolve_effective_theme("auto", false), "light");
            assert_eq!(resolve_effective_theme("AUTO", true), "dark");
            assert_eq!(resolve_effective_theme("unknown", false), "light");

            assert_eq!(next_theme_preference("dark"), "light");
            assert_eq!(next_theme_preference("light"), "auto");
            assert_eq!(next_theme_preference("auto"), "dark");
            assert_eq!(next_theme_preference("weird"), "dark");
        }

        #[test]
        fn reading_streak_rollover_consecutive_and_gap() {
            let mut s = ReadingSessionStats::default();
            advance_reading_streak(&mut s, "2026-03-01", 120, 4);
            assert_eq!(s.today_date, "2026-03-01");
            assert_eq!(s.today_seconds, 120);
            assert_eq!(s.today_passages, 4);
            assert_eq!(s.total_seconds, 120);
            assert_eq!(s.streak_days, 1);
            assert_eq!(s.last_read_date, "2026-03-01");

            // Same day accumulates and preserves streak.
            advance_reading_streak(&mut s, "2026-03-01", 60, 2);
            assert_eq!(s.today_seconds, 180);
            assert_eq!(s.today_passages, 6);
            assert_eq!(s.total_seconds, 180);
            assert_eq!(s.streak_days, 1);

            // Consecutive day rolls daily totals and increments streak.
            advance_reading_streak(&mut s, "2026-03-02", 90, 3);
            assert_eq!(s.today_date, "2026-03-02");
            assert_eq!(s.today_seconds, 90);
            assert_eq!(s.today_passages, 3);
            assert_eq!(s.total_seconds, 270);
            assert_eq!(s.streak_days, 2);
            assert_eq!(s.last_read_date, "2026-03-02");

            // Day rollover with zero reading resets daily counters without bumping streak.
            advance_reading_streak(&mut s, "2026-03-03", 0, 0);
            assert_eq!(s.today_seconds, 0);
            assert_eq!(s.today_passages, 0);
            assert_eq!(s.streak_days, 2);
            assert_eq!(s.last_read_date, "2026-03-02");

            // Gap of >1 day resets streak to 1.
            advance_reading_streak(&mut s, "2026-03-05", 30, 1);
            assert_eq!(s.streak_days, 1);
            assert_eq!(s.last_read_date, "2026-03-05");
            assert_eq!(s.total_seconds, 300);

            // Leap-year boundary: Feb 29 -> Mar 1 increments streak.
            let mut leap = ReadingSessionStats {
                today_date: "2024-02-29".into(),
                last_read_date: "2024-02-29".into(),
                streak_days: 5,
                ..Default::default()
            };
            advance_reading_streak(&mut leap, "2024-03-01", 10, 1);
            assert_eq!(leap.streak_days, 6);
        }

        #[test]
        fn reading_progress_roundtrip_and_cap() {
            let rec = ReadingProgressRecord {
                book_id: 7,
                chapter_index: 2,
                chapter_title: "Chapter 3".into(),
                passage_idx: 15,
                percent: 42.5,
                eta_label: "18m left".into(),
                updated_at_ms: 1_700_000_000_000,
                finished: false,
            };
            let json = serde_json::to_string(&rec).expect("serialize ReadingProgressRecord");
            let back: ReadingProgressRecord =
                serde_json::from_str(&json).expect("deserialize ReadingProgressRecord");
            assert_eq!(back, rec);

            let mut map = BTreeMap::new();
            for i in 1..=(READING_INDEX_MAX as i64 + 10) {
                upsert_reading_progress(
                    &mut map,
                    ReadingProgressRecord {
                        book_id: i,
                        chapter_index: 0,
                        chapter_title: format!("Ch {i}"),
                        passage_idx: 0,
                        percent: 10.0,
                        eta_label: String::new(),
                        updated_at_ms: i * 100,
                        finished: false,
                    },
                );
            }
            assert_eq!(map.len(), READING_INDEX_MAX);
            assert!(!map.contains_key(&1));
            assert!(!map.contains_key(&10));
            assert!(map.contains_key(&11));
            assert!(map.contains_key(&(READING_INDEX_MAX as i64 + 10)));
        }

        #[test]
        fn library_display_name_handles_paths() {
            assert_eq!(library_display_name(None), "Genesis Library");
            assert_eq!(library_display_name(Some("  ")), "Genesis Library");
            assert_eq!(
                library_display_name(Some("/home/user/Books/SciFi/")),
                "SciFi"
            );
            assert_eq!(
                library_display_name(Some(r"C:\Users\me\My Library")),
                "My Library"
            );
        }

        #[test]
        fn viewport_tier_classification_and_helpers() {
            assert_eq!(ViewportTier::default(), ViewportTier::Standard);

            let cases = [
                (780.0, ViewportTier::Compact, "compact", "Compact", false, false),
                (1023.0, ViewportTier::Compact, "compact", "Compact", false, false),
                (1024.0, ViewportTier::Standard, "standard", "Standard", false, false),
                (1679.0, ViewportTier::Standard, "standard", "Standard", false, false),
                (1680.0, ViewportTier::Wide, "wide", "Wide", true, false),
                (2159.0, ViewportTier::Wide, "wide", "Wide", true, false),
                (2160.0, ViewportTier::Ultrawide, "ultrawide", "Ultrawide", true, true),
                (3440.0, ViewportTier::Ultrawide, "ultrawide", "Ultrawide", true, true),
                (f64::NAN, ViewportTier::Standard, "standard", "Standard", false, false),
                (f64::INFINITY, ViewportTier::Standard, "standard", "Standard", false, false),
                (f64::NEG_INFINITY, ViewportTier::Standard, "standard", "Standard", false, false),
            ];
            for (px, expected, as_s, label, wide_or_uw, uw) in cases {
                let tier = classify_viewport_width(px);
                assert_eq!(tier, expected, "width {px}");
                assert_eq!(tier.as_str(), as_s, "as_str for {px}");
                assert_eq!(tier.display_label(), label, "display_label for {px}");
                assert_eq!(
                    tier.is_wide_or_ultrawide(),
                    wide_or_uw,
                    "is_wide_or_ultrawide for {px}"
                );
                assert_eq!(tier.is_ultrawide(), uw, "is_ultrawide for {px}");
            }
        }

        #[test]
        fn device_class_boundaries_and_helpers() {
            assert_eq!(DeviceClass::default(), DeviceClass::Desktop);
            assert_eq!(KEY_EINK_MODE, "genesis_eink_mode");

            let cases = [
                (-500.0, DeviceClass::Phone, "phone", true),
                (-1.0, DeviceClass::Phone, "phone", true),
                (390.0, DeviceClass::Phone, "phone", true),
                (600.0, DeviceClass::Phone, "phone", true),
                (767.9, DeviceClass::Phone, "phone", true),
                (768.0, DeviceClass::Tablet, "tablet", true),
                (1024.0, DeviceClass::Tablet, "tablet", true),
                (1179.9, DeviceClass::Tablet, "tablet", true),
                (1180.0, DeviceClass::Tablet, "tablet", true),
                (1180.1, DeviceClass::Desktop, "desktop", false),
                (1280.0, DeviceClass::Desktop, "desktop", false),
                (2159.9, DeviceClass::Desktop, "desktop", false),
                (2160.0, DeviceClass::Ultrawide, "ultrawide", false),
                (2560.0, DeviceClass::Ultrawide, "ultrawide", false),
                (f64::NAN, DeviceClass::Desktop, "desktop", false),
                (f64::INFINITY, DeviceClass::Desktop, "desktop", false),
                (f64::NEG_INFINITY, DeviceClass::Desktop, "desktop", false),
            ];
            for (width, expected, attr, touch) in cases {
                let dc = DeviceClass::from_width(width);
                assert_eq!(dc, expected, "width {width}");
                assert_eq!(dc.as_attr(), attr, "as_attr for {width}");
                assert_eq!(dc.is_touch_layout(), touch, "is_touch_layout for {width}");
            }
        }

        #[test]
        fn classify_reader_tap_zone_matrix() {
            let xs = [
                -0.1,
                0.0,
                0.24,
                0.25,
                0.5,
                0.75,
                0.76,
                1.0,
                1.2,
                f64::NAN,
                f64::INFINITY,
                f64::NEG_INFINITY,
            ];
            for (rtl, left_handed) in [
                (false, false),
                (false, true),
                (true, false),
                (true, true),
            ] {
                let flipped = rtl ^ left_handed;
                let left = if flipped {
                    TapZoneAction::NextPage
                } else {
                    TapZoneAction::PrevPage
                };
                let right = if flipped {
                    TapZoneAction::PrevPage
                } else {
                    TapZoneAction::NextPage
                };
                for x in xs {
                    let expected = if !x.is_finite() {
                        TapZoneAction::ToggleHud
                    } else if x < 0.25 {
                        left
                    } else if x > 0.75 {
                        right
                    } else {
                        TapZoneAction::ToggleHud
                    };
                    assert_eq!(
                        classify_reader_tap_zone(x, rtl, left_handed),
                        expected,
                        "x={x} rtl={rtl} left_handed={left_handed}"
                    );
                }
            }
        }
    }
}

pub use shell_model::{
    DeviceClass, KEY_EINK_MODE, KEY_READING_INDEX, KEY_READING_STATS, KEY_SIDEBAR_COLLAPSED,
    MiniPlayerTrack, READING_INDEX_MAX, ReadingProgressRecord, ReadingSessionStats, TapZoneAction,
    ViewportTier, advance_reading_streak, classify_reader_tap_zone, classify_viewport_width,
    library_display_name, next_theme_preference, resolve_effective_theme, upsert_reading_progress,
};

#[cfg(target_arch = "wasm32")]
mod shell {
    use js_sys::{Function, Reflect};
    use leptos::html::Audio;
    use leptos::prelude::*;
    use leptos::task::spawn_local;
    use leptos_router::components::A;
    use leptos_router::hooks::{use_location, use_navigate};
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::{JsCast, JsValue};
    use web_sys::KeyboardEvent;

    use crate::components::a11y::{
        A11yQuickBar, KeyboardShortcutsDialog, LiveAnnouncer, use_focus_trap,
    };
    use crate::components::shell_model::library_display_name;
    use crate::format::{format_duration_secs, format_stars, route_title, status_badge_variant};
    use crate::state::{
        AppState, DeviceClass, ToastKind, apply_device_class_dom, apply_eink_dom, apply_theme_dom,
    };
    use crate::tauri_bridge;

    fn play_audio_safe(el: &web_sys::HtmlAudioElement) {
        if let Ok(promise) = el.play() {
            spawn_local(async move {
                let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
            });
        }
    }

    fn is_library_route(pathname: &str) -> bool {
        pathname == "/" || pathname == "/library" || pathname.starts_with("/library/")
    }

    fn parse_reader_book_id(pathname: &str) -> Option<i64> {
        let rest = pathname.strip_prefix("/read/")?;
        let seg = rest.split('/').next()?.trim();
        seg.parse::<i64>().ok().filter(|&id| id > 0)
    }

    fn window_title_for_route(pathname: &str, cached_book_title: Option<&str>) -> String {
        if pathname == "/" || pathname.starts_with("/library") {
            "Library".to_string()
        } else if pathname.starts_with("/read") {
            match cached_book_title.map(str::trim).filter(|s| !s.is_empty()) {
                Some(t) => t.to_string(),
                None => "Reader".to_string(),
            }
        } else if pathname.starts_with("/studio") {
            "Studio".to_string()
        } else if pathname.starts_with("/settings") {
            "Settings".to_string()
        } else if pathname.starts_with("/login") {
            "Sign In".to_string()
        } else {
            "Genesis".to_string()
        }
    }

    #[component]
    pub fn BrandMark() -> impl IntoView {
        view! {
            <img
                class="brand-crest"
                src="/brand/genesis-icon-round.png"
                alt="Genesis emblem: golden astrolabe framing an open luminous codex with rose-pink starlight petals"
            />
        }
    }

    #[component]
    pub fn ThemeToggle() -> impl IntoView {
        let state = expect_context::<AppState>();
        let label = move || match state.theme.get().as_str() {
            "light" => "Light",
            "auto" => "Auto",
            _ => "Dark",
        };
        let icon = move || match state.theme.get().as_str() {
            "light" => "☀",
            "auto" => "◐",
            _ => "☾",
        };
        let aria = move || match state.theme.get().as_str() {
            "dark" => "Color theme: Dark. Switch to Light theme",
            "light" => "Color theme: Light. Switch to Auto (system) theme",
            _ => "Color theme: Auto (system). Switch to Dark theme",
        };
        let title = move || match state.theme.get().as_str() {
            "dark" => "Theme: Dark (click for Light)",
            "light" => "Theme: Light (click for Auto)",
            _ => "Theme: Auto (click for Dark)",
        };
        view! {
            <button
                type="button"
                class="btn btn-sm"
                aria-label=aria
                title=title
                on:click=move |_| state.toggle_theme()
            >
                <span aria-hidden="true">{icon}</span>
                <span>{label}</span>
            </button>
        }
    }

    #[component]
    pub fn StatusBadge(#[prop(into)] label: Signal<String>) -> impl IntoView {
        let cls = move || format!("badge badge-{}", status_badge_variant(&label.get()));
        view! {
            <span class=cls>{label}</span>
        }
    }

    #[component]
    pub fn ProgressBar(
        percent: Signal<f64>,
        #[prop(optional)] ok: Signal<bool>,
    ) -> impl IntoView {
        let fill_cls = move || {
            if ok.get() {
                "progress-fill ok"
            } else {
                "progress-fill"
            }
        };
        let width_style = move || format!("width: {:.1}%;", percent.get().clamp(0.0, 100.0));
        let now_attr = move || format!("{:.0}", percent.get().clamp(0.0, 100.0));
        view! {
            <div
                class="progress-track"
                role="progressbar"
                aria-valuemin="0"
                aria-valuemax="100"
                aria-valuenow=now_attr
            >
                <div class=fill_cls style=width_style></div>
            </div>
        }
    }

    #[component]
    pub fn StarRating(rating: Option<i64>) -> impl IntoView {
        let text = format_stars(rating);
        let aria = format!("{} out of 5 stars", rating.unwrap_or(0) as f32 / 2.0);
        view! {
            <span class="stars" role="img" aria-label=aria>{text}</span>
        }
    }

    #[component]
    pub fn ErrorBanner(message: Signal<Option<String>>) -> impl IntoView {
        view! {
            <Show when=move || message.get().is_some()>
                <div class="banner banner-error mb-1" role="alert">
                    <span>{move || message.get().unwrap_or_default()}</span>
                </div>
            </Show>
        }
    }

    #[component]
    pub fn EmptyState(
        #[prop(into)] title: String,
        #[prop(into)] description: String,
        #[prop(optional)] children: Option<Children>,
    ) -> impl IntoView {
        view! {
            <div class="empty-state">
                <h3>{title}</h3>
                <p class="muted">{description}</p>
                {children.map(|c| view! { <div class="mt-2">{c()}</div> })}
            </div>
        }
    }

    #[component]
    pub fn ToastHost() -> impl IntoView {
        let state = expect_context::<AppState>();
        view! {
            <div class="toast-host" aria-live="polite">
                <For
                    each=move || state.toasts.get()
                    key=|t| t.id
                    children=move |toast| {
                        let cls = match toast.kind {
                            ToastKind::Ok => "toast toast-ok",
                            ToastKind::Error => "toast toast-error",
                            ToastKind::Info => "toast toast-info",
                        };
                        let id = toast.id;
                        view! {
                            <div class=cls role="status">
                                <span>{toast.message}</span>
                                <button
                                    type="button"
                                    class="btn btn-ghost btn-sm"
                                    aria-label="Dismiss notification"
                                    on:click=move |_| state.dismiss_toast(id)
                                >
                                    "×"
                                </button>
                            </div>
                        }
                    }
                />
            </div>
        }
    }

    #[component]
    pub fn OfflineBanner() -> impl IntoView {
        let state = expect_context::<AppState>();
        view! {
            <Show when=move || state.is_offline.get()>
                <div class="offline-banner" role="status" aria-live="polite">
                    <div class="row" style="gap:10px;">
                        <span class="offline-dot" aria-hidden="true"></span>
                        <div>
                            <strong>
                                {move || if state.reconnecting.get() {
                                    "Reconnecting to calibre-server…"
                                } else {
                                    "Offline — calibre-server unreachable"
                                }}
                            </strong>
                            <div class="subtle">
                                {move || state.offline_reason.get().unwrap_or_else(|| "WASM Libretto Mode & cached UI remain usable while offline.".to_string())}
                            </div>
                        </div>
                    </div>
                    <button
                        type="button"
                        class="btn btn-sm"
                        disabled=move || state.reconnecting.get()
                        on:click=move |_| state.retry_connection()
                    >
                        {move || if state.reconnecting.get() { "Retrying…" } else { "↻ Retry Connection" }}
                    </button>
                </div>
            </Show>
        }
    }

    #[component]
    pub fn ShortcutsModal() -> impl IntoView {
        view! { <KeyboardShortcutsDialog /> }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct PaletteEntry {
        id: String,
        kind: &'static str,
        label: String,
        hint: String,
        book_id: Option<i64>,
    }

    #[component]
    pub fn GlobalCommandPalette(open: RwSignal<bool>) -> impl IntoView {
        let state = expect_context::<AppState>();
        let navigate = use_navigate();
        let query = RwSignal::new(String::new());
        let active_idx = RwSignal::new(0usize);
        let books_fetched = RwSignal::new(false);

        use_focus_trap(
            Signal::derive(move || open.get()),
            "global-command-palette-modal",
        );

        // Reset query and lazily fetch library books on first open.
        Effect::new(move |_| {
            if open.get() {
                query.set(String::new());
                active_idx.set(0);
                if !books_fetched.get_untracked() {
                    books_fetched.set(true);
                    let client = state.client();
                    spawn_local(async move {
                        if let Ok(resp) = client.list_books(None).await {
                            let _ = state.library_book_count.try_set(resp.total);
                            for b in resp.books.into_iter().take(60) {
                                if state.known_book_titles.try_get_untracked().is_some() {
                                    state.cache_book_title(b.id, b.title);
                                }
                            }
                        }
                    });
                }
            }
        });

        let entries = Memo::new(move |_| {
            let q = query.get().trim().to_ascii_lowercase();
            let mut items = vec![
                PaletteEntry {
                    id: "nav-library".into(),
                    kind: "Go",
                    label: "Go to Library".into(),
                    hint: "/library".into(),
                    book_id: None,
                },
                PaletteEntry {
                    id: "nav-reader".into(),
                    kind: "Go",
                    label: "Go to Reader".into(),
                    hint: "Whispersync".into(),
                    book_id: None,
                },
                PaletteEntry {
                    id: "nav-studio".into(),
                    kind: "Go",
                    label: "Go to Audiobook Studio".into(),
                    hint: "/studio".into(),
                    book_id: None,
                },
                PaletteEntry {
                    id: "nav-settings".into(),
                    kind: "Go",
                    label: "Go to Settings".into(),
                    hint: "/settings".into(),
                    book_id: None,
                },
                PaletteEntry {
                    id: "toggle-sidebar".into(),
                    kind: "View",
                    label: "Toggle Sidebar".into(),
                    hint: "Ctrl+\\".into(),
                    book_id: None,
                },
                PaletteEntry {
                    id: "cycle-theme".into(),
                    kind: "View",
                    label: "Cycle Theme (Dark / Light / Auto)".into(),
                    hint: state.theme.get(),
                    book_id: None,
                },
                PaletteEntry {
                    id: "toggle-eink".into(),
                    kind: "View",
                    label: "Toggle E-Ink Mode".into(),
                    hint: if state.eink_mode.get() {
                        "On".into()
                    } else {
                        "Off".into()
                    },
                    book_id: None,
                },
                PaletteEntry {
                    id: "toggle-fullscreen".into(),
                    kind: "View",
                    label: "Toggle Fullscreen".into(),
                    hint: "F11".into(),
                    book_id: None,
                },
                PaletteEntry {
                    id: "zoom-in".into(),
                    kind: "Zoom",
                    label: "Zoom In".into(),
                    hint: format!("{}%", state.a11y.get().ui_scale_pct),
                    book_id: None,
                },
                PaletteEntry {
                    id: "zoom-out".into(),
                    kind: "Zoom",
                    label: "Zoom Out".into(),
                    hint: format!("{}%", state.a11y.get().ui_scale_pct),
                    book_id: None,
                },
                PaletteEntry {
                    id: "zoom-reset".into(),
                    kind: "Zoom",
                    label: "Reset Zoom to 100%".into(),
                    hint: "100%".into(),
                    book_id: None,
                },
                PaletteEntry {
                    id: "open-shortcuts".into(),
                    kind: "Help",
                    label: "Keyboard Shortcuts".into(),
                    hint: "?".into(),
                    book_id: None,
                },
            ];

            state.known_book_titles.with(|map| {
                for (&bid, title) in map.iter() {
                    items.push(PaletteEntry {
                        id: format!("book-{bid}"),
                        kind: "Book",
                        label: title.clone(),
                        hint: format!("Book #{bid}"),
                        book_id: Some(bid),
                    });
                }
            });

            if q.is_empty() {
                items
            } else {
                items
                    .into_iter()
                    .filter(|it| {
                        it.label.to_ascii_lowercase().contains(&q)
                            || it.kind.to_ascii_lowercase().contains(&q)
                            || it.hint.to_ascii_lowercase().contains(&q)
                    })
                    .collect()
            }
        });

        let nav_exec = navigate.clone();
        let execute = move |entry: &PaletteEntry| {
            open.set(false);
            if let Some(bid) = entry.book_id {
                state.record_last_opened_book(bid);
                nav_exec(&format!("/read/{bid}"), Default::default());
                return;
            }
            match entry.id.as_str() {
                "nav-library" => nav_exec("/library", Default::default()),
                "nav-reader" => {
                    let href = state.resolve_reader_href_untracked();
                    nav_exec(&href, Default::default());
                }
                "nav-studio" => nav_exec("/studio", Default::default()),
                "nav-settings" => nav_exec("/settings", Default::default()),
                "toggle-sidebar" => state.toggle_sidebar(),
                "cycle-theme" => state.toggle_theme(),
                "toggle-eink" => state.toggle_eink_mode(),
                "toggle-fullscreen" => {
                    state.request_fullscreen_toggle();
                    tauri_bridge::toggle_browser_fullscreen();
                }
                "zoom-in" => state.adjust_ui_scale(1),
                "zoom-out" => state.adjust_ui_scale(-1),
                "zoom-reset" => state.reset_ui_scale(),
                "open-shortcuts" => state.toggle_shortcuts_modal(),
                _ => {}
            }
        };

        let exec_sv = StoredValue::new_local(execute);

        let on_keydown = move |ev: KeyboardEvent| match ev.key().as_str() {
            "Escape" => {
                ev.prevent_default();
                open.set(false);
            }
            "ArrowDown" => {
                ev.prevent_default();
                let len = entries.with_untracked(|v| v.len());
                if len > 0 {
                    active_idx.update(|i| *i = (*i + 1) % len);
                }
            }
            "ArrowUp" => {
                ev.prevent_default();
                let len = entries.with_untracked(|v| v.len());
                if len > 0 {
                    active_idx.update(|i| *i = (*i + len - 1) % len);
                }
            }
            "Enter" => {
                ev.prevent_default();
                let idx = active_idx.get_untracked();
                let chosen = entries.with_untracked(|v| v.get(idx).cloned());
                if let Some(item) = chosen {
                    exec_sv.with_value(|f| f(&item));
                }
            }
            _ => {}
        };

        view! {
            <Show when=move || open.get()>
                <div
                    class="modal-backdrop global-cmd-palette-backdrop"
                    on:click=move |_| open.set(false)
                >
                    <div
                        id="global-command-palette-modal"
                        class="global-cmd-palette card"
                        role="dialog"
                        aria-modal="true"
                        aria-label="Global command palette"
                        on:click=move |ev| ev.stop_propagation()
                        on:keydown=on_keydown
                    >
                        <div class="global-cmd-palette-head">
                            <input
                                type="search"
                                class="global-cmd-palette-input"
                                placeholder="Jump to book, route, or command…"
                                aria-label="Search commands and books"
                                prop:value=move || query.get()
                                on:input=move |ev| {
                                    query.set(event_target_value(&ev));
                                    active_idx.set(0);
                                }
                            />
                            <button
                                type="button"
                                class="btn btn-ghost btn-sm"
                                aria-label="Close command palette"
                                on:click=move |_| open.set(false)
                            >
                                "Esc"
                            </button>
                        </div>
                        <div class="global-cmd-palette-list" role="listbox">
                            <Show
                                when=move || !entries.get().is_empty()
                                fallback=move || view! {
                                    <div class="subtle" style="padding:12px;">
                                        "No matching commands or books."
                                    </div>
                                }
                            >
                                {move || {
                                    let list = entries.get();
                                    let cur_active = active_idx.get();
                                    list.into_iter()
                                        .enumerate()
                                        .map(|(idx, item)| {
                                            let item_click = item.clone();
                                            let is_active = idx == cur_active;
                                            let cls = if is_active {
                                                "global-cmd-palette-item active"
                                            } else {
                                                "global-cmd-palette-item"
                                            };
                                            view! {
                                                <button
                                                    type="button"
                                                    role="option"
                                                    aria-selected=move || {
                                                        if is_active { "true" } else { "false" }
                                                    }
                                                    class=cls
                                                    on:mouseenter=move |_| active_idx.set(idx)
                                                    on:click=move |_| {
                                                        exec_sv.with_value(|f| f(&item_click));
                                                    }
                                                >
                                                    <span class="badge badge-info">{item.kind}</span>
                                                    <span class="global-cmd-palette-label">{item.label}</span>
                                                    <span class="subtle">{item.hint}</span>
                                                </button>
                                            }
                                        })
                                        .collect_view()
                                }}
                            </Show>
                        </div>
                    </div>
                </div>
            </Show>
        }
    }

    #[component]
    pub fn GlobalMiniPlayer() -> impl IntoView {
        let state = expect_context::<AppState>();
        let location = use_location();
        let audio_ref = NodeRef::<Audio>::new();
        let loaded_key = RwSignal::new(String::new());

        let visible_track = Signal::derive(move || {
            let track = state.mini_player.get()?;
            let path = location.pathname.get();
            let active_reader_id = parse_reader_book_id(&path);
            if active_reader_id == Some(track.book_id) {
                None
            } else {
                Some(track)
            }
        });

        // Synchronize real <audio> element with MiniPlayerTrack without resetting playback on ticks.
        Effect::new(move |_| {
            let Some(track) = visible_track.get() else {
                if let Some(el) = audio_ref.get_untracked() {
                    let _ = el.pause();
                }
                loaded_key.set(String::new());
                return;
            };
            let Some(el) = audio_ref.get() else {
                return;
            };
            let key = format!("{}|{}", track.book_id, track.audio_url);
            if loaded_key.get_untracked() != key {
                loaded_key.set(key);
                let resolved_url = tauri_bridge::resolve_api_url(
                    &state.api_base_url.get_untracked(),
                    &track.audio_url,
                );
                el.set_src(&resolved_url);
                el.set_playback_rate(track.playback_rate.clamp(0.5, 3.0));
                if track.current_secs.is_finite() && track.current_secs > 0.0 {
                    el.set_current_time(track.current_secs);
                }
                if track.playing {
                    play_audio_safe(&el);
                }
            } else {
                if (el.playback_rate() - track.playback_rate).abs() > 0.01 {
                    el.set_playback_rate(track.playback_rate.clamp(0.5, 3.0));
                }
                if track.playing && el.paused() {
                    play_audio_safe(&el);
                } else if !track.playing && !el.paused() {
                    let _ = el.pause();
                }
            }
        });

        let toggle_play = move |_| {
            let Some(el) = audio_ref.get_untracked() else {
                return;
            };
            if el.paused() {
                play_audio_safe(&el);
                let _ = state.mini_player.try_update(|slot| {
                    if let Some(t) = slot.as_mut() {
                        t.playing = true;
                    }
                });
            } else {
                let _ = el.pause();
                let _ = state.mini_player.try_update(|slot| {
                    if let Some(t) = slot.as_mut() {
                        t.playing = false;
                    }
                });
            }
        };

        let seek_by = move |delta: f64| {
            let Some(el) = audio_ref.get_untracked() else {
                return;
            };
            let dur = el.duration();
            let upper = if dur.is_finite() && dur > 0.0 {
                dur
            } else {
                f64::MAX
            };
            let next = (el.current_time() + delta).clamp(0.0, upper);
            el.set_current_time(next);
            let _ = state.mini_player.try_update(|slot| {
                if let Some(t) = slot.as_mut() {
                    t.current_secs = next;
                }
            });
        };

        let on_seek_input = move |ev: leptos::ev::Event| {
            if let Ok(val) = event_target_value(&ev).parse::<f64>()
                && val.is_finite()
            {
                if let Some(el) = audio_ref.get_untracked() {
                    el.set_current_time(val.max(0.0));
                }
                let _ = state.mini_player.try_update(|slot| {
                    if let Some(t) = slot.as_mut() {
                        t.current_secs = val.max(0.0);
                    }
                });
            }
        };

        view! {
            <Show when=move || visible_track.get().is_some()>
                {move || {
                    let Some(track) = visible_track.get() else {
                        return ().into_any();
                    };
                    let book_href = format!("/read/{}", track.book_id);
                    let dur_max = if track.duration_secs.is_finite() && track.duration_secs > 0.0 {
                        track.duration_secs
                    } else {
                        1.0
                    };
                    let cur_val = track.current_secs.clamp(0.0, dur_max);
                    let time_label = format!(
                        "{} / {}",
                        format_duration_secs(track.current_secs),
                        format_duration_secs(track.duration_secs),
                    );
                    let play_icon = if track.playing { "⏸" } else { "▶" };
                    let play_aria = if track.playing {
                        "Pause audiobook"
                    } else {
                        "Resume audiobook"
                    };

                    view! {
                        <aside class="global-mini-player" aria-label="Mini audio player">
                            <audio
                                node_ref=audio_ref
                                preload="metadata"
                                style="display:none;"
                                on:timeupdate=move |_| {
                                    if let Some(el) = audio_ref.get_untracked() {
                                        let cur = el.current_time();
                                        let dur = el.duration();
                                        let _ = state.mini_player.try_update(|slot| {
                                            if let Some(t) = slot.as_mut() {
                                                if cur.is_finite() {
                                                    t.current_secs = cur;
                                                }
                                                if dur.is_finite() && dur > 0.0 {
                                                    t.duration_secs = dur;
                                                }
                                            }
                                        });
                                    }
                                }
                                on:loadedmetadata=move |_| {
                                    if let Some(el) = audio_ref.get_untracked() {
                                        let dur = el.duration();
                                        let _ = state.mini_player.try_update(|slot| {
                                            if let Some(t) = slot.as_mut()
                                                && dur.is_finite()
                                                && dur > 0.0
                                            {
                                                t.duration_secs = dur;
                                            }
                                        });
                                    }
                                }
                                on:play=move |_| {
                                    let _ = state.mini_player.try_update(|slot| {
                                        if let Some(t) = slot.as_mut() {
                                            t.playing = true;
                                        }
                                    });
                                }
                                on:pause=move |_| {
                                    let _ = state.mini_player.try_update(|slot| {
                                        if let Some(t) = slot.as_mut() {
                                            t.playing = false;
                                        }
                                    });
                                }
                                on:ended=move |_| {
                                    let _ = state.mini_player.try_update(|slot| {
                                        if let Some(t) = slot.as_mut() {
                                            t.playing = false;
                                        }
                                    });
                                }
                            />
                            <div class="mini-player-meta">
                                <strong class="mini-player-title">{track.book_title}</strong>
                                <span class="subtle mini-player-chapter">{track.chapter_title}</span>
                            </div>
                            <div class="mini-player-controls">
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    aria-label="Seek back 15 seconds"
                                    on:click=move |_| seek_by(-15.0)
                                >
                                    "-15s"
                                </button>
                                <button
                                    type="button"
                                    class="btn btn-primary btn-sm"
                                    aria-label=play_aria
                                    on:click=toggle_play
                                >
                                    {play_icon}
                                </button>
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    aria-label="Seek forward 30 seconds"
                                    on:click=move |_| seek_by(30.0)
                                >
                                    "+30s"
                                </button>
                            </div>
                            <div class="mini-player-progress">
                                <input
                                    type="range"
                                    class="mini-player-seek"
                                    aria-label="Playback position"
                                    min="0"
                                    max=format!("{dur_max:.1}")
                                    step="0.5"
                                    prop:value=format!("{cur_val:.1}")
                                    on:input=on_seek_input
                                />
                                <span class="subtle mini-player-time">{time_label}</span>
                            </div>
                            <div class="mini-player-actions">
                                <A href=book_href attr:class="btn btn-sm">
                                    "Open Book →"
                                </A>
                                <button
                                    type="button"
                                    class="btn btn-ghost btn-sm"
                                    aria-label="Dismiss mini player"
                                    on:click=move |_| state.dismiss_mini_player()
                                >
                                    "✕"
                                </button>
                            </div>
                        </aside>
                    }
                    .into_any()
                }}
            </Show>
        }
    }

    #[component]
    pub fn AppShell(children: Children) -> impl IntoView {
        let state = expect_context::<AppState>();
        let announcer = expect_context::<LiveAnnouncer>();
        let location = use_location();
        let navigate = use_navigate();

        let page_title = move || route_title(&location.pathname.get());
        let is_reader_route = move || location.pathname.get().starts_with("/read/");
        let last_announced_path = RwSignal::new(String::new());
        let fetching_title_id = RwSignal::new(None::<i64>);
        let global_palette_open = RwSignal::new(false);

        // Route native/menu `command_palette_tick` to GlobalCommandPalette on non-Library routes.
        let last_global_palette_tick =
            RwSignal::new(state.command_palette_tick.get_untracked());
        Effect::new(move |_| {
            let tick = state.command_palette_tick.get();
            if tick != last_global_palette_tick.get_untracked() {
                last_global_palette_tick.set(tick);
                let path = location.pathname.get_untracked();
                if !is_library_route(&path) {
                    global_palette_open.update(|o| *o = !*o);
                }
            }
        });

        // Live OS color-scheme listener for `theme == "auto"`.
        let mq_cleanup: StoredValue<Option<(JsValue, Closure<dyn FnMut(JsValue)>)>, LocalStorage> =
            StoredValue::new_local(None);
        if let Some(win) = web_sys::window()
            && let Ok(mm_val) = Reflect::get(win.as_ref(), &JsValue::from_str("matchMedia"))
            && let Ok(mm_fn) = mm_val.dyn_into::<Function>()
            && let Ok(mql) = mm_fn.call1(
                win.as_ref(),
                &JsValue::from_str("(prefers-color-scheme: dark)"),
            )
            && !mql.is_null()
            && !mql.is_undefined()
        {
            let cb = Closure::wrap(Box::new(move |_ev: JsValue| {
                if state
                    .theme
                    .try_get_untracked()
                    .is_some_and(|t| t == "auto")
                {
                    apply_theme_dom("auto");
                }
            }) as Box<dyn FnMut(JsValue)>);
            if let Ok(add_val) = Reflect::get(&mql, &JsValue::from_str("addEventListener"))
                && let Ok(add_fn) = add_val.dyn_into::<Function>()
            {
                let _ = add_fn.call2(&mql, &JsValue::from_str("change"), cb.as_ref());
            }
            mq_cleanup.set_value(Some((mql, cb)));
        }

        // Announce route changes politely for screen-reader users, track last opened book,
        // and sync document.title + native Tauri OS window title dynamically.
        Effect::new(move |_| {
            let path = location.pathname.get();
            let reader_book_id = parse_reader_book_id(&path);
            let cached_title = reader_book_id.and_then(|id| {
                state.record_last_opened_book(id);
                state.lookup_book_title(id)
            });

            if let Some(book_id) = reader_book_id
                && cached_title.is_none()
                && fetching_title_id.get_untracked() != Some(book_id)
            {
                fetching_title_id.set(Some(book_id));
                let client = state.client();
                spawn_local(async move {
                    if let Ok(book) = client.get_book(book_id).await {
                        state.cache_book_title(book_id, book.title);
                    }
                    if fetching_title_id.get_untracked() == Some(book_id) {
                        fetching_title_id.set(None);
                    }
                });
            }

            let win_label = window_title_for_route(&path, cached_title.as_deref());
            tauri_bridge::set_document_and_window_title(&win_label);

            if last_announced_path.get_untracked() != path {
                last_announced_path.set(path.clone());
                let title = cached_title
                    .unwrap_or_else(|| route_title(&path).to_string());
                announcer.announce_polite(&format!("Navigated to {title}"));
            }
        });

        // Global keyboard shortcut listener for `Ctrl+\`, `Ctrl+K`, `?`, `Alt+H`, and `Escape`.
        let key_listener = window_event_listener(leptos::ev::keydown, move |ev: KeyboardEvent| {
            if (ev.ctrl_key() || ev.meta_key()) && !ev.alt_key() {
                if ev.key() == "\\" {
                    ev.prevent_default();
                    state.toggle_sidebar();
                    return;
                }
                if ev.key().eq_ignore_ascii_case("k") && !ev.shift_key() {
                    let path = location.pathname.get_untracked();
                    // LibraryView handles Ctrl+K directly on `/` and `/library` with its richer palette.
                    if !is_library_route(&path) {
                        ev.prevent_default();
                        global_palette_open.update(|o| *o = !*o);
                    }
                    return;
                }
                return;
            }
            if ev.alt_key() && !ev.ctrl_key() && !ev.meta_key() {
                if ev.key().eq_ignore_ascii_case("h") {
                    ev.prevent_default();
                    state.toggle_shortcuts_modal();
                }
                return;
            }
            if let Some(target) = ev.target()
                && let Some(el) = target.dyn_ref::<web_sys::HtmlElement>()
            {
                let tag = el.tag_name().to_ascii_lowercase();
                if tag == "input" || tag == "textarea" || tag == "select" {
                    if ev.key() == "Escape" {
                        if global_palette_open.get_untracked() {
                            global_palette_open.set(false);
                        } else {
                            let _ = el.blur();
                        }
                    }
                    return;
                }
            }
            match ev.key().as_str() {
                "?" => {
                    ev.prevent_default();
                    state.toggle_shortcuts_modal();
                }
                "Escape" => {
                    if global_palette_open.get_untracked() {
                        ev.prevent_default();
                        global_palette_open.set(false);
                    } else if state.shortcuts_open.get_untracked() {
                        ev.prevent_default();
                        state.shortcuts_open.set(false);
                    }
                }
                _ => {}
            }
        });
        // Synchronize `data-viewport-tier` attribute on `<html>` for responsive CSS tiers.
        Effect::new(move |_| {
            let tier = state.viewport_tier.get();
            if let Some(doc) = web_sys::window().and_then(|w| w.document())
                && let Some(root) = doc.document_element()
            {
                let _ = root.set_attribute("data-viewport-tier", tier.as_str());
            }
        });

        // Synchronize `data-device-class` and `data-eink-mode` attributes on `<html>`.
        let prev_device_class = RwSignal::new(state.device_class.get_untracked());
        if state.device_class.get_untracked() == DeviceClass::Tablet
            && !state.sidebar_user_toggled.get_untracked()
        {
            let _ = state.sidebar_collapsed.try_set(true);
        }
        Effect::new(move |_| {
            let device = state.device_class.get();
            apply_device_class_dom(device);
        });
        Effect::new(move |_| {
            let eink = state.eink_mode.get();
            apply_eink_dom(eink);
        });

        let resize_listener = window_event_listener(leptos::ev::resize, move |_| {
            let next = crate::state::current_viewport_tier();
            if state.viewport_tier.try_get_untracked() != Some(next) {
                let _ = state.viewport_tier.try_set(next);
            }
            let next_device = crate::state::current_device_class();
            if let Some(prev_device) = prev_device_class.try_get_untracked()
                && prev_device != next_device
            {
                let _ = prev_device_class.try_set(next_device);
                let _ = state.device_class.try_set(next_device);
                if !state.sidebar_user_toggled.try_get_untracked().unwrap_or(false) {
                    if next_device == DeviceClass::Tablet {
                        let _ = state.sidebar_collapsed.try_set(true);
                    } else if prev_device == DeviceClass::Tablet
                        && matches!(next_device, DeviceClass::Desktop | DeviceClass::Ultrawide)
                    {
                        let _ = state.sidebar_collapsed.try_set(false);
                    }
                }
            }
        });
        let offline_listener = window_event_listener(leptos::ev::offline, move |_| {
            state.mark_offline("Browser reports device is offline.");
            announcer.announce_assertive("Connection lost. Offline mode active.");
        });
        let online_listener = window_event_listener(leptos::ev::online, move |_| {
            state.retry_connection();
        });
        on_cleanup(move || {
            key_listener.remove();
            resize_listener.remove();
            offline_listener.remove();
            online_listener.remove();
            mq_cleanup.update_value(|slot| {
                if let Some((mql, cb)) = slot.take()
                    && let Ok(rem_val) =
                        Reflect::get(&mql, &JsValue::from_str("removeEventListener"))
                    && let Ok(rem_fn) = rem_val.dyn_into::<Function>()
                {
                    let _ = rem_fn.call2(&mql, &JsValue::from_str("change"), cb.as_ref());
                }
            });
        });

        let on_logout = move |_| {
            let client = state.client();
            let nav = navigate.clone();
            spawn_local(async move {
                let _ = client.logout().await;
                state.clear_session();
                state.push_toast("Signed out", ToastKind::Info);
                nav("/login", Default::default());
            });
        };

        view! {
            <div class="skip-links">
                <a class="skip-link" href="#main-content">"Skip to main content"</a>
                <a class="skip-link" href="#a11y-controls">"Accessibility options"</a>
            </div>
            <div class=move || {
                if state.sidebar_collapsed.get() {
                    "app-shell sidebar-collapsed"
                } else {
                    "app-shell"
                }
            }>
                <aside class="sidebar" aria-label="Application sidebar">
                    <div class="sidebar-header">
                        <A href="/library" attr:class="brand" attr:title="Genesis Library">
                            <BrandMark />
                            <span class="brand-wordmark">
                                "Genesis"
                                <span class="brand-sub">"As I've Written"</span>
                            </span>
                        </A>
                        <button
                            type="button"
                            class="btn btn-ghost btn-sm sidebar-collapse-btn"
                            title=move || {
                                if state.sidebar_collapsed.get() {
                                    "Expand sidebar (Ctrl+\\)"
                                } else {
                                    "Collapse sidebar (Ctrl+\\)"
                                }
                            }
                            aria-label=move || {
                                if state.sidebar_collapsed.get() {
                                    "Expand sidebar"
                                } else {
                                    "Collapse sidebar"
                                }
                            }
                            on:click=move |_| state.toggle_sidebar()
                        >
                            {move || if state.sidebar_collapsed.get() { "»" } else { "«" }}
                        </button>
                    </div>

                    <nav class="nav-list" aria-label="Primary navigation">
                        <A
                            href="/library"
                            attr:class="nav-link"
                            attr:title=move || state.tr("nav.library")
                        >
                            <span class="nav-icon" aria-hidden="true">"▤"</span>
                            <span class="nav-label">{move || state.tr("nav.library")}</span>
                        </A>
                        <A
                            href=move || state.resolve_reader_href()
                            attr:class="nav-link"
                            attr:title=move || state.tr("nav.reader")
                        >
                            <span class="nav-icon" aria-hidden="true">"♫"</span>
                            <span class="nav-label">{move || state.tr("nav.reader")}</span>
                        </A>
                        <A
                            href="/studio"
                            attr:class="nav-link"
                            attr:title=move || state.tr("nav.studio")
                        >
                            <span class="nav-icon" aria-hidden="true">"◉"</span>
                            <span class="nav-label">{move || state.tr("nav.studio")}</span>
                        </A>
                        <A
                            href="/settings"
                            attr:class="nav-link"
                            attr:title=move || state.tr("nav.settings")
                        >
                            <span class="nav-icon" aria-hidden="true">"⚙"</span>
                            <span class="nav-label">{move || state.tr("nav.settings")}</span>
                        </A>
                    </nav>

                    <div class="sidebar-footer">
                        <Show
                            when=move || !state.is_zero_login_local()
                            fallback=move || view! {
                                <div class="user-pill local-mode-card">
                                    <span class="user-avatar" aria-hidden="true">"⌂"</span>
                                    <div style="min-width:0;flex:1;">
                                        <div style="font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">
                                            "Local Library"
                                        </div>
                                        <div class="subtle">"Zero-login desktop mode"</div>
                                    </div>
                                </div>
                                <A href="/settings#server-connection" attr:class="btn btn-sm" attr:style="width:100%;justify-content:center;">
                                    "Connect Remote Server…"
                                </A>
                            }
                        >
                            <Show when=move || state.user.get().is_some()>
                                <div class="user-pill">
                                    <span class="user-avatar" aria-hidden="true">
                                        {move || state.user.get().and_then(|u| u.username.chars().next()).unwrap_or('?').to_string()}
                                    </span>
                                    <div style="min-width:0;flex:1;">
                                        <div style="font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">
                                            {move || state.user.get().map(|u| u.username).unwrap_or_default()}
                                        </div>
                                        <div class="subtle">
                                            {move || state.user.get().map(|u| u.role).unwrap_or_default()}
                                        </div>
                                    </div>
                                </div>
                            </Show>
                            <div class="row">
                                <button type="button" class="btn btn-sm" style="width:100%;justify-content:center;" on:click=on_logout.clone()>"Sign Out"</button>
                            </div>
                        </Show>
                    </div>
                </aside>

                <div class="main-area">
                    <Show when=move || !is_reader_route()>
                        <header class="topbar" role="banner">
                            <div class="topbar-title">{page_title}</div>
                            <div class="topbar-actions">
                                {move || {
                                    crate::tauri_bridge::desktop_status_pill(
                                        state.is_desktop_runtime.get(),
                                        state.desktop_local_mode.get(),
                                        &state.api_base_url.get(),
                                    )
                                    .map(|pill| {
                                        let cls = format!("badge badge-{}", pill.variant);
                                        view! {
                                            <span
                                                class=cls
                                                role="status"
                                                title=pill.title
                                                aria-label=pill.aria_label
                                            >
                                                {pill.label}
                                            </span>
                                        }
                                    })
                                }}
                                <A11yQuickBar />
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    title="Keyboard shortcuts (? or Alt+H)"
                                    aria-label="Open keyboard shortcuts dialog"
                                    on:click=move |_| state.toggle_shortcuts_modal()
                                >
                                    "?"
                                </button>
                                <ThemeToggle />
                            </div>
                        </header>
                    </Show>

                    <OfflineBanner />

                    <main
                        id="main-content"
                        class=move || {
                            if is_reader_route() {
                                "content content-reader"
                            } else {
                                "content"
                            }
                        }
                        tabindex="-1"
                    >
                        {children()}
                    </main>

                    <GlobalMiniPlayer />

                    <footer class="desktop-status-bar" aria-label="Workspace status">
                        <span class="status-item">
                            {move || library_display_name(state.desktop_library_path.get().as_deref())}
                        </span>
                        <Show when=move || { state.library_book_count.get() > 0 }>
                            <span class="status-item">
                                {move || {
                                    let total = state.library_book_count.get();
                                    let sel = state.library_selected_count.get();
                                    let noun = if total == 1 { "book" } else { "books" };
                                    if sel > 0 {
                                        format!("{total} {noun} · {sel} selected")
                                    } else {
                                        format!("{total} {noun}")
                                    }
                                }}
                            </span>
                        </Show>
                        <span class="status-item">
                            {move || format!("Zoom {}%", state.a11y.get().ui_scale_pct)}
                        </span>
                        <span class="status-item">
                            {move || match state.theme.get().as_str() {
                                "light" => "Theme: Light",
                                "auto" => "Theme: Auto",
                                _ => "Theme: Dark",
                            }}
                        </span>
                        <Show when=move || state.is_wide_or_ultrawide()>
                            <span class="status-bar-tier">
                                {move || state.viewport_tier.get().display_label()}
                            </span>
                        </Show>
                        <span class=move || {
                            if state.is_offline.get() {
                                "status-item status-offline"
                            } else if state.desktop_local_mode.get()
                                || state.api_base_url.get().is_empty()
                                || tauri_bridge::is_loopback_url(&state.api_base_url.get())
                            {
                                "status-item status-local"
                            } else {
                                "status-item status-remote"
                            }
                        }>
                            {move || {
                                if state.is_offline.get() {
                                    "● Offline"
                                } else if state.desktop_local_mode.get()
                                    || state.api_base_url.get().is_empty()
                                    || tauri_bridge::is_loopback_url(&state.api_base_url.get())
                                {
                                    "● Local Loopback"
                                } else {
                                    "● Remote"
                                }
                            }}
                        </span>
                    </footer>
                </div>

                <GlobalCommandPalette open=global_palette_open />
                <KeyboardShortcutsDialog />

                <Show when=move || !is_reader_route()>
                    <nav class="mobile-nav" aria-label="Mobile navigation">
                        <A href="/library" attr:class="mobile-nav-link">
                            <span aria-hidden="true">"▤"</span>
                            <span>{move || state.tr("nav.library")}</span>
                        </A>
                        <A href=move || state.resolve_reader_href() attr:class="mobile-nav-link">
                            <span aria-hidden="true">"♫"</span>
                            <span>{move || state.tr("nav.reader")}</span>
                        </A>
                        <A href="/studio" attr:class="mobile-nav-link">
                            <span aria-hidden="true">"◉"</span>
                            <span>{move || state.tr("nav.studio")}</span>
                        </A>
                        <A href="/settings" attr:class="mobile-nav-link">
                            <span aria-hidden="true">"⚙"</span>
                            <span>{move || state.tr("nav.settings")}</span>
                        </A>
                    </nav>
                </Show>
            </div>
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub use shell::*;
