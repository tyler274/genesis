//! Pure, host-testable Manga & Comic spread layout engine and reader preferences.
//!
//! Compiles on both native hosts and `wasm32-unknown-unknown` with zero `web_sys` dependencies.

use serde::{Deserialize, Serialize};

/// Minimum allowed comic zoom percentage.
pub const COMIC_ZOOM_MIN: u16 = 50;

/// Maximum allowed comic zoom percentage.
pub const COMIC_ZOOM_MAX: u16 = 300;

/// Viewport width breakpoint below which devices default to single-page mode (matches `DeviceClass::Phone`).
const PHONE_BREAKPOINT_PX: f64 = 768.0;

/// Storage key for global comic reader preferences.
pub const KEY_COMIC_PREFS_GLOBAL: &str = "genesis_comic_prefs_global";

/// Returns the `localStorage` key for per-book comic reader overrides.
pub fn comic_book_prefs_key(book_id: i64) -> String {
    format!("genesis_comic_prefs_book_{book_id}")
}

/// Returns `true` for supported comic/manga archive formats (`CBZ`, `CBT`, `CBR`, `CB7`).
pub fn is_comic_format(fmt: &str) -> bool {
    matches!(
        fmt.trim().to_ascii_uppercase().as_str(),
        "CBZ" | "CBT" | "CBR" | "CB7"
    )
}

/// Reading progression and page layout mode for manga and comic books.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ComicReadingMode {
    #[default]
    MangaRtlSpread,
    ComicLtrSpread,
    SinglePageRtl,
    SinglePageLtr,
    WebtoonVertical,
    ContinuousHorizontal,
}

impl ComicReadingMode {
    /// All supported reading modes in display order.
    pub const ALL: &'static [Self] = &[
        Self::MangaRtlSpread,
        Self::ComicLtrSpread,
        Self::SinglePageRtl,
        Self::SinglePageLtr,
        Self::WebtoonVertical,
        Self::ContinuousHorizontal,
    ];

    /// Returns `true` for right-to-left reading modes (Japanese manga order).
    pub const fn is_rtl(self) -> bool {
        matches!(self, Self::MangaRtlSpread | Self::SinglePageRtl)
    }

    /// Returns `true` for two-page spread layout modes.
    pub const fn is_spread(self) -> bool {
        matches!(self, Self::MangaRtlSpread | Self::ComicLtrSpread)
    }

    /// Returns `true` for continuous vertical scrolling (webtoon) mode.
    pub const fn is_webtoon(self) -> bool {
        matches!(self, Self::WebtoonVertical)
    }

    /// Returns `true` for continuous horizontal strip scrolling mode.
    pub const fn is_continuous_horizontal(self) -> bool {
        matches!(self, Self::ContinuousHorizontal)
    }

    /// Returns the stable serialization / storage key for this mode.
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::MangaRtlSpread => "manga_rtl_spread",
            Self::ComicLtrSpread => "comic_ltr_spread",
            Self::SinglePageRtl => "single_page_rtl",
            Self::SinglePageLtr => "single_page_ltr",
            Self::WebtoonVertical => "webtoon_vertical",
            Self::ContinuousHorizontal => "continuous_horizontal",
        }
    }

    /// Parses a mode from its stable key (case-insensitive, trimmed).
    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "manga_rtl_spread" => Some(Self::MangaRtlSpread),
            "comic_ltr_spread" => Some(Self::ComicLtrSpread),
            "single_page_rtl" => Some(Self::SinglePageRtl),
            "single_page_ltr" => Some(Self::SinglePageLtr),
            "webtoon_vertical" => Some(Self::WebtoonVertical),
            "continuous_horizontal" => Some(Self::ContinuousHorizontal),
            _ => None,
        }
    }

    /// Returns the human-readable label for UI selectors.
    pub const fn label(self) -> &'static str {
        match self {
            Self::MangaRtlSpread => "Manga Spread (RTL)",
            Self::ComicLtrSpread => "Comic Spread (LTR)",
            Self::SinglePageRtl => "Single Page (RTL)",
            Self::SinglePageLtr => "Single Page (LTR)",
            Self::WebtoonVertical => "Webtoon (Vertical)",
            Self::ContinuousHorizontal => "Continuous Horizontal",
        }
    }
}

/// Image scaling / fitting strategy for comic pages and spreads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ComicFitMode {
    #[default]
    FitScreen,
    FitWidth,
    FitHeight,
    Original,
    SmartFit,
}

impl ComicFitMode {
    /// All supported fit modes in display order.
    pub const ALL: &'static [Self] = &[
        Self::FitScreen,
        Self::FitWidth,
        Self::FitHeight,
        Self::Original,
        Self::SmartFit,
    ];

    /// Returns the stable serialization / storage key for this fit mode.
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::FitScreen => "fit_screen",
            Self::FitWidth => "fit_width",
            Self::FitHeight => "fit_height",
            Self::Original => "original",
            Self::SmartFit => "smart_fit",
        }
    }

    /// Parses a fit mode from its stable key (case-insensitive, trimmed).
    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "fit_screen" => Some(Self::FitScreen),
            "fit_width" => Some(Self::FitWidth),
            "fit_height" => Some(Self::FitHeight),
            "original" => Some(Self::Original),
            "smart_fit" => Some(Self::SmartFit),
            _ => None,
        }
    }

    /// Returns the human-readable label for UI selectors.
    pub const fn label(self) -> &'static str {
        match self {
            Self::FitScreen => "Fit Screen",
            Self::FitWidth => "Fit Width",
            Self::FitHeight => "Fit Height",
            Self::Original => "Original Size",
            Self::SmartFit => "Smart Fit",
        }
    }
}

/// Mihon-compatible tap navigation zone preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ComicTapZonePreset {
    #[default]
    LShaped,
    Kindle,
    Edge,
    RightAndLeft,
    Disabled,
}

impl ComicTapZonePreset {
    pub const ALL: &'static [Self] = &[
        Self::LShaped,
        Self::Kindle,
        Self::Edge,
        Self::RightAndLeft,
        Self::Disabled,
    ];

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::LShaped => "l_shaped",
            Self::Kindle => "kindle",
            Self::Edge => "edge",
            Self::RightAndLeft => "right_and_left",
            Self::Disabled => "disabled",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "l_shaped" => Some(Self::LShaped),
            "kindle" => Some(Self::Kindle),
            "edge" => Some(Self::Edge),
            "right_and_left" => Some(Self::RightAndLeft),
            "disabled" => Some(Self::Disabled),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::LShaped => "L-shaped",
            Self::Kindle => "Kindle",
            Self::Edge => "Edge",
            Self::RightAndLeft => "Right and left",
            Self::Disabled => "Disabled",
        }
    }
}

/// Action triggered by tapping a comic reader viewport region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComicTapAction {
    PrevPage,
    NextPage,
    ToggleHud,
}

/// Classifies a normalized `(x_frac, y_frac)` tap coordinate in `0.0..=1.0` according to
/// the selected Mihon tap-zone preset, reading direction (`is_rtl`), and `inverted` flag.
///
/// Non-finite coordinates or `Disabled` always return [`ComicTapAction::ToggleHud`].
pub fn classify_comic_tap_zone(
    preset: ComicTapZonePreset,
    x_frac: f64,
    y_frac: f64,
    is_rtl: bool,
    inverted: bool,
) -> ComicTapAction {
    if !x_frac.is_finite() || !y_frac.is_finite() {
        return ComicTapAction::ToggleHud;
    }
    let x = x_frac.clamp(0.0, 1.0);
    let y = y_frac.clamp(0.0, 1.0);

    let base = match preset {
        ComicTapZonePreset::LShaped => {
            // Top third and middle-left -> Prev; center cell -> Menu; bottom third and middle-right -> Next.
            if y < 1.0 / 3.0 {
                ComicTapAction::PrevPage
            } else if y > 2.0 / 3.0 {
                ComicTapAction::NextPage
            } else if x < 1.0 / 3.0 {
                ComicTapAction::PrevPage
            } else if x > 2.0 / 3.0 {
                ComicTapAction::NextPage
            } else {
                ComicTapAction::ToggleHud
            }
        }
        ComicTapZonePreset::Kindle => {
            // Top third -> Menu; lower two thirds -> left Prev, right Next.
            if y < 1.0 / 3.0 {
                ComicTapAction::ToggleHud
            } else if x < 1.0 / 3.0 {
                ComicTapAction::PrevPage
            } else {
                ComicTapAction::NextPage
            }
        }
        ComicTapZonePreset::Edge => {
            // Left edge -> Prev; right edge or bottom strip -> Next; upper center -> Menu.
            if x < 0.25 {
                ComicTapAction::PrevPage
            } else if x > 0.75 || y > 0.75 {
                ComicTapAction::NextPage
            } else {
                ComicTapAction::ToggleHud
            }
        }
        ComicTapZonePreset::RightAndLeft => {
            // Classic 3-column split: left Prev, center Menu, right Next.
            if x < 1.0 / 3.0 {
                ComicTapAction::PrevPage
            } else if x > 2.0 / 3.0 {
                ComicTapAction::NextPage
            } else {
                ComicTapAction::ToggleHud
            }
        }
        ComicTapZonePreset::Disabled => ComicTapAction::ToggleHud,
    };

    if is_rtl ^ inverted {
        match base {
            ComicTapAction::PrevPage => ComicTapAction::NextPage,
            ComicTapAction::NextPage => ComicTapAction::PrevPage,
            ComicTapAction::ToggleHud => ComicTapAction::ToggleHud,
        }
    } else {
        base
    }
}

/// CSS `mix-blend-mode` options for the Mihon custom color filter overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ComicColorBlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    ColorDodge,
    ColorBurn,
}

impl ComicColorBlendMode {
    pub const ALL: &'static [Self] = &[
        Self::Normal,
        Self::Multiply,
        Self::Screen,
        Self::Overlay,
        Self::ColorDodge,
        Self::ColorBurn,
    ];

    pub const fn as_css(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Multiply => "multiply",
            Self::Screen => "screen",
            Self::Overlay => "overlay",
            Self::ColorDodge => "color-dodge",
            Self::ColorBurn => "color-burn",
        }
    }

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Multiply => "multiply",
            Self::Screen => "screen",
            Self::Overlay => "overlay",
            Self::ColorDodge => "color_dodge",
            Self::ColorBurn => "color_burn",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "normal" => Some(Self::Normal),
            "multiply" => Some(Self::Multiply),
            "screen" => Some(Self::Screen),
            "overlay" => Some(Self::Overlay),
            "color_dodge" | "color-dodge" => Some(Self::ColorDodge),
            "color_burn" | "color-burn" => Some(Self::ColorBurn),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "Default",
            Self::Multiply => "Multiply",
            Self::Screen => "Screen",
            Self::Overlay => "Overlay",
            Self::ColorDodge => "Lighten (Dodge)",
            Self::ColorBurn => "Darken (Burn)",
        }
    }
}

/// Comic reader stage background color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ComicBackground {
    #[default]
    Black,
    Gray,
    White,
}

impl ComicBackground {
    pub const ALL: &'static [Self] = &[Self::Black, Self::Gray, Self::White];

    pub const fn as_css_color(self) -> &'static str {
        match self {
            Self::Black => "#000000",
            Self::Gray => "#2a2a2e",
            Self::White => "#ffffff",
        }
    }

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Black => "black",
            Self::Gray => "gray",
            Self::White => "white",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "black" => Some(Self::Black),
            "gray" => Some(Self::Gray),
            "white" => Some(Self::White),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Black => "Black",
            Self::Gray => "Gray",
            Self::White => "White",
        }
    }
}

/// Initial zoom anchor position when zoomed in or opening a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ComicZoomStart {
    #[default]
    Automatic,
    Left,
    Right,
    Center,
}

impl ComicZoomStart {
    pub const ALL: &'static [Self] = &[Self::Automatic, Self::Left, Self::Right, Self::Center];

    pub const fn as_css_origin(self, is_rtl: bool) -> &'static str {
        match self {
            Self::Automatic => {
                if is_rtl {
                    "top right"
                } else {
                    "top left"
                }
            }
            Self::Left => "top left",
            Self::Right => "top right",
            Self::Center => "center center",
        }
    }

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Left => "left",
            Self::Right => "right",
            Self::Center => "center",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "automatic" => Some(Self::Automatic),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "center" => Some(Self::Center),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Center => "Center",
        }
    }
}

/// Which half of a wide landscape page is represented by a split virtual slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComicSplitHalf {
    Left,
    Right,
}

impl ComicSplitHalf {
    pub const fn as_query_value(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// Logical display slot referencing an archive page index and optional split half.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComicPageSlot {
    pub page_index: usize,
    pub split: Option<ComicSplitHalf>,
}

/// Expands landscape/double-page entries into two virtual half-page slots when
/// `split_wide_pages` is `true` (`Right` then `Left` in RTL; `Left` then `Right` in LTR).
pub fn expand_split_wide_pages(
    pages: &[ComicPageSpec],
    split_wide_pages: bool,
    rtl: bool,
) -> Vec<ComicPageSlot> {
    let mut slots = Vec::with_capacity(pages.len());
    for page in pages {
        if split_wide_pages && page.is_landscape_or_double() {
            let (first, second) = if rtl {
                (ComicSplitHalf::Right, ComicSplitHalf::Left)
            } else {
                (ComicSplitHalf::Left, ComicSplitHalf::Right)
            };
            slots.push(ComicPageSlot {
                page_index: page.index,
                split: Some(first),
            });
            slots.push(ComicPageSlot {
                page_index: page.index,
                split: Some(second),
            });
        } else {
            slots.push(ComicPageSlot {
                page_index: page.index,
                split: None,
            });
        }
    }
    slots
}

/// Mihon-style custom color tint overlay and image filter settings.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComicColorFilter {
    pub enabled: bool,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
    pub blend_mode: ComicColorBlendMode,
    /// Relative brightness adjustment percentage (`-75..=100`, where `0` is neutral).
    pub brightness_pct: i16,
    pub grayscale: bool,
    pub invert: bool,
}

impl Default for ComicColorFilter {
    fn default() -> Self {
        Self {
            enabled: false,
            r: 255,
            g: 214,
            b: 140,
            a: 0.18,
            blend_mode: ComicColorBlendMode::Normal,
            brightness_pct: 0,
            grayscale: false,
            invert: false,
        }
    }
}

impl ComicColorFilter {
    /// Returns a copy with alpha clamped to `0.0..=1.0` and brightness clamped to `-75..=100`.
    pub fn clamped(mut self) -> Self {
        self.a = if self.a.is_finite() {
            self.a.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.brightness_pct = self.brightness_pct.clamp(-75, 100);
        self
    }

    /// Returns the CSS `filter` property value for comic page `<img>` elements.
    pub fn css_image_filter(&self) -> String {
        let f = self.clamped();
        let mut parts = Vec::with_capacity(3);
        if f.brightness_pct != 0 {
            let pct = (100_i16 + f.brightness_pct).clamp(25, 200);
            parts.push(format!("brightness({pct}%)"));
        }
        if f.grayscale {
            parts.push("grayscale(100%)".to_string());
        }
        if f.invert {
            parts.push("invert(100%)".to_string());
        }
        if parts.is_empty() {
            "none".to_string()
        } else {
            parts.join(" ")
        }
    }

    /// Returns an inline CSS style string for the translucent tint overlay, or `None` when disabled.
    pub fn css_overlay_style(&self) -> Option<String> {
        let f = self.clamped();
        if !f.enabled || f.a <= 0.0 {
            return None;
        }
        Some(format!(
            "background-color: rgba({}, {}, {}, {:.3}); mix-blend-mode: {};",
            f.r,
            f.g,
            f.b,
            f.a,
            f.blend_mode.as_css()
        ))
    }
}

/// Metadata for a single comic/manga page used to compute spread pairing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComicPageSpec {
    pub index: usize,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub is_double_page: bool,
}

impl ComicPageSpec {
    /// Returns `true` if the page is explicitly flagged as a double-page spread
    /// or has landscape pixel dimensions (`width > height > 0`).
    pub fn is_landscape_or_double(&self) -> bool {
        self.is_double_page
            || matches!((self.width, self.height), (Some(w), Some(h)) if w > h && h > 0)
    }
}

/// A rendered spread containing one or two logical page indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComicSpread {
    /// Logical reading-order page indices contained in this spread.
    pub pages: Vec<usize>,
    /// Canonical anchor page index (first page in logical reading order).
    pub primary_page: usize,
}

/// Computes logical spreads for `pages` according to `mode` and `solo_cover`.
///
/// - In `SinglePageRtl`, `SinglePageLtr`, and `WebtoonVertical`, each page forms its own spread.
/// - In `MangaRtlSpread` and `ComicLtrSpread`:
///   - When `solo_cover` is `true`, page `0` (the first element) stands alone.
///   - Any page where [`ComicPageSpec::is_landscape_or_double`] is `true` always stands alone
///     and is never paired with a portrait page.
///   - Remaining consecutive portrait pages pair cleanly as `(p, p + 1)`.
pub fn compute_comic_spreads(
    pages: &[ComicPageSpec],
    mode: ComicReadingMode,
    solo_cover: bool,
) -> Vec<ComicSpread> {
    if pages.is_empty() {
        return Vec::new();
    }

    if !mode.is_spread() {
        return pages
            .iter()
            .map(|p| ComicSpread {
                pages: vec![p.index],
                primary_page: p.index,
            })
            .collect();
    }

    let mut spreads = Vec::with_capacity(pages.len());
    let mut i = 0usize;

    if solo_cover {
        let cover = pages[0].index;
        spreads.push(ComicSpread {
            pages: vec![cover],
            primary_page: cover,
        });
        i = 1;
    }

    while i < pages.len() {
        let cur = &pages[i];
        if cur.is_landscape_or_double() {
            spreads.push(ComicSpread {
                pages: vec![cur.index],
                primary_page: cur.index,
            });
            i += 1;
        } else if i + 1 < pages.len() && !pages[i + 1].is_landscape_or_double() {
            spreads.push(ComicSpread {
                pages: vec![cur.index, pages[i + 1].index],
                primary_page: cur.index,
            });
            i += 2;
        } else {
            spreads.push(ComicSpread {
                pages: vec![cur.index],
                primary_page: cur.index,
            });
            i += 1;
        }
    }

    spreads
}

/// Returns the left-to-right visual display order of pages inside `spread`.
///
/// For two-page spreads in RTL mode, returns `[right, left]` (reversed logical order).
/// Otherwise returns `spread.pages` unchanged.
pub fn spread_visual_order(spread: &ComicSpread, rtl: bool) -> Vec<usize> {
    if rtl && spread.pages.len() == 2 {
        vec![spread.pages[1], spread.pages[0]]
    } else {
        spread.pages.clone()
    }
}

/// Finds the spread index containing `page`, safely falling back to the nearest bound.
///
/// Returns `0` when `spreads` is empty.
pub fn spread_index_for_page(spreads: &[ComicSpread], page: usize) -> usize {
    if spreads.is_empty() {
        return 0;
    }
    if let Some(pos) = spreads.iter().position(|s| s.pages.contains(&page)) {
        return pos;
    }
    spreads
        .iter()
        .position(|s| s.pages.iter().any(|&p| p >= page))
        .unwrap_or(spreads.len() - 1)
}

/// Steps from the spread containing `current_page` by `delta` spreads and returns the
/// clamped target spread's `primary_page`.
///
/// Returns `0` when `spreads` is empty.
pub fn step_spread(spreads: &[ComicSpread], current_page: usize, delta: i32) -> usize {
    if spreads.is_empty() {
        return 0;
    }
    let cur_idx = spread_index_for_page(spreads, current_page) as i64;
    let max_idx = (spreads.len() - 1) as i64;
    let next_idx = cur_idx.saturating_add(i64::from(delta)).clamp(0, max_idx) as usize;
    spreads[next_idx].primary_page
}

/// Returns unique, in-bounds page indices to preload around `current_page`:
/// up to `lookahead` upcoming pages followed by 1 previous page, without duplicates
/// and excluding `current_page` itself.
pub fn preload_page_indices(page_count: usize, current_page: usize, lookahead: usize) -> Vec<usize> {
    if page_count == 0 {
        return Vec::new();
    }
    let cur = current_page.min(page_count - 1);
    let mut out = Vec::with_capacity(lookahead.saturating_add(1).min(page_count));

    let end = cur.saturating_add(1).saturating_add(lookahead).min(page_count);
    for idx in (cur + 1)..end {
        if idx != cur && !out.contains(&idx) {
            out.push(idx);
        }
    }

    if let Some(prev) = cur.checked_sub(1)
        && prev != cur
        && !out.contains(&prev)
    {
        out.push(prev);
    }

    out
}

/// Selects the default reading mode for a comic/manga based on viewport width.
///
/// Phone viewports (`width < 768.0` and finite) default to single-page mode;
/// tablet, desktop, ultrawide, and non-finite widths default to two-page spread mode.
pub fn default_mode_for_comic(is_manga: bool, viewport_width: f64) -> ComicReadingMode {
    let is_phone = viewport_width.is_finite() && viewport_width < PHONE_BREAKPOINT_PX;
    match (is_manga, is_phone) {
        (true, true) => ComicReadingMode::SinglePageRtl,
        (true, false) => ComicReadingMode::MangaRtlSpread,
        (false, true) => ComicReadingMode::SinglePageLtr,
        (false, false) => ComicReadingMode::ComicLtrSpread,
    }
}

/// Clamps comic zoom percentage to `50..=300`.
pub fn clamp_comic_zoom(pct: u16) -> u16 {
    pct.clamp(COMIC_ZOOM_MIN, COMIC_ZOOM_MAX)
}

/// Persisted global or per-comic reader preferences with full Mihon parity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComicReaderPrefs {
    pub mode: ComicReadingMode,
    pub fit: ComicFitMode,
    pub solo_cover: bool,
    pub zoom_pct: u16,
    pub last_page: usize,
    pub tap_zone_preset: ComicTapZonePreset,
    pub invert_tap_zones: bool,
    pub show_tap_zones: bool,
    pub invert_volume_keys: bool,
    pub crop_borders: bool,
    pub split_wide_pages: bool,
    pub auto_webtoon: bool,
    /// Side padding percentage in Webtoon mode (`0..=25`).
    pub webtoon_padding_pct: u8,
    pub webtoon_gaps: bool,
    pub show_page_number: bool,
    pub background: ComicBackground,
    pub zoom_start: ComicZoomStart,
    pub color_filter: ComicColorFilter,
    pub incognito: bool,
    pub per_book_override: bool,
}

impl Default for ComicReaderPrefs {
    fn default() -> Self {
        Self {
            mode: ComicReadingMode::default(),
            fit: ComicFitMode::default(),
            solo_cover: true,
            zoom_pct: 100,
            last_page: 0,
            tap_zone_preset: ComicTapZonePreset::default(),
            invert_tap_zones: false,
            show_tap_zones: false,
            invert_volume_keys: false,
            crop_borders: false,
            split_wide_pages: false,
            auto_webtoon: true,
            webtoon_padding_pct: 0,
            webtoon_gaps: false,
            show_page_number: true,
            background: ComicBackground::default(),
            zoom_start: ComicZoomStart::default(),
            color_filter: ComicColorFilter::default(),
            incognito: false,
            per_book_override: false,
        }
    }
}

impl ComicReaderPrefs {
    /// Returns a copy with all numeric bounds safely clamped.
    pub fn sanitized(mut self) -> Self {
        self.zoom_pct = clamp_comic_zoom(self.zoom_pct);
        self.webtoon_padding_pct = self.webtoon_padding_pct.min(25);
        self.color_filter = self.color_filter.clamped();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn portrait(index: usize) -> ComicPageSpec {
        ComicPageSpec {
            index,
            width: Some(1200),
            height: Some(1800),
            is_double_page: false,
        }
    }

    fn landscape(index: usize) -> ComicPageSpec {
        ComicPageSpec {
            index,
            width: Some(2400),
            height: Some(1800),
            is_double_page: false,
        }
    }

    fn double_flagged(index: usize) -> ComicPageSpec {
        ComicPageSpec {
            index,
            width: Some(1200),
            height: Some(1800),
            is_double_page: true,
        }
    }

    #[test]
    fn reading_mode_and_fit_mode_helpers_roundtrip() {
        assert_eq!(ComicReadingMode::default(), ComicReadingMode::MangaRtlSpread);
        for &mode in ComicReadingMode::ALL {
            assert_eq!(ComicReadingMode::from_key(mode.as_key()), Some(mode));
            assert_eq!(
                ComicReadingMode::from_key(&format!("  {}  ", mode.as_key().to_ascii_uppercase())),
                Some(mode)
            );
            assert!(!mode.label().is_empty());
            let json = serde_json::to_string(&mode).expect("serialize mode");
            assert_eq!(json, format!("\"{}\"", mode.as_key()));
            let back: ComicReadingMode = serde_json::from_str(&json).expect("deserialize mode");
            assert_eq!(back, mode);
        }
        assert_eq!(ComicReadingMode::from_key("invalid"), None);

        assert!(ComicReadingMode::MangaRtlSpread.is_rtl());
        assert!(ComicReadingMode::MangaRtlSpread.is_spread());
        assert!(!ComicReadingMode::MangaRtlSpread.is_webtoon());

        assert!(!ComicReadingMode::ComicLtrSpread.is_rtl());
        assert!(ComicReadingMode::ComicLtrSpread.is_spread());
        assert!(!ComicReadingMode::ComicLtrSpread.is_webtoon());

        assert!(ComicReadingMode::SinglePageRtl.is_rtl());
        assert!(!ComicReadingMode::SinglePageRtl.is_spread());
        assert!(!ComicReadingMode::SinglePageRtl.is_webtoon());

        assert!(!ComicReadingMode::SinglePageLtr.is_rtl());
        assert!(!ComicReadingMode::SinglePageLtr.is_spread());
        assert!(!ComicReadingMode::SinglePageLtr.is_webtoon());

        assert!(!ComicReadingMode::WebtoonVertical.is_rtl());
        assert!(!ComicReadingMode::WebtoonVertical.is_spread());
        assert!(ComicReadingMode::WebtoonVertical.is_webtoon());

        assert_eq!(ComicFitMode::default(), ComicFitMode::FitScreen);
        for &fit in ComicFitMode::ALL {
            assert_eq!(ComicFitMode::from_key(fit.as_key()), Some(fit));
            assert!(!fit.label().is_empty());
            let json = serde_json::to_string(&fit).expect("serialize fit");
            assert_eq!(json, format!("\"{}\"", fit.as_key()));
            let back: ComicFitMode = serde_json::from_str(&json).expect("deserialize fit");
            assert_eq!(back, fit);
        }
        assert_eq!(ComicFitMode::from_key("stretch"), None);
    }

    #[test]
    fn page_spec_landscape_and_double_detection() {
        assert!(!portrait(0).is_landscape_or_double());
        assert!(landscape(1).is_landscape_or_double());
        assert!(double_flagged(2).is_landscape_or_double());

        // Square and zero-height or missing dimensions are not landscape.
        assert!(
            !ComicPageSpec {
                index: 3,
                width: Some(1500),
                height: Some(1500),
                is_double_page: false,
            }
            .is_landscape_or_double()
        );
        assert!(
            !ComicPageSpec {
                index: 4,
                width: Some(1500),
                height: Some(0),
                is_double_page: false,
            }
            .is_landscape_or_double()
        );
        assert!(
            !ComicPageSpec {
                index: 5,
                width: None,
                height: Some(1000),
                is_double_page: false,
            }
            .is_landscape_or_double()
        );
    }

    #[test]
    fn spreads_handle_empty_single_and_non_spread_modes() {
        assert!(compute_comic_spreads(&[], ComicReadingMode::MangaRtlSpread, true).is_empty());

        let one = vec![portrait(0)];
        let one_spread = compute_comic_spreads(&one, ComicReadingMode::MangaRtlSpread, true);
        assert_eq!(
            one_spread,
            vec![ComicSpread {
                pages: vec![0],
                primary_page: 0
            }]
        );

        let pages: Vec<_> = (0..4).map(portrait).collect();
        for mode in [
            ComicReadingMode::SinglePageRtl,
            ComicReadingMode::SinglePageLtr,
            ComicReadingMode::WebtoonVertical,
        ] {
            let spreads = compute_comic_spreads(&pages, mode, true);
            assert_eq!(spreads.len(), 4);
            for (idx, sp) in spreads.iter().enumerate() {
                assert_eq!(sp.pages, vec![idx]);
                assert_eq!(sp.primary_page, idx);
            }
        }
    }

    #[test]
    fn spreads_handle_solo_cover_and_odd_page_counts() {
        // 6 portrait pages with solo cover: [0], [1, 2], [3, 4], [5]
        let pages: Vec<_> = (0..6).map(portrait).collect();
        let with_cover = compute_comic_spreads(&pages, ComicReadingMode::MangaRtlSpread, true);
        assert_eq!(
            with_cover,
            vec![
                ComicSpread { pages: vec![0], primary_page: 0 },
                ComicSpread { pages: vec![1, 2], primary_page: 1 },
                ComicSpread { pages: vec![3, 4], primary_page: 3 },
                ComicSpread { pages: vec![5], primary_page: 5 },
            ]
        );

        // 5 portrait pages without solo cover: [0, 1], [2, 3], [4]
        let five: Vec<_> = (0..5).map(portrait).collect();
        let no_cover = compute_comic_spreads(&five, ComicReadingMode::ComicLtrSpread, false);
        assert_eq!(
            no_cover,
            vec![
                ComicSpread { pages: vec![0, 1], primary_page: 0 },
                ComicSpread { pages: vec![2, 3], primary_page: 2 },
                ComicSpread { pages: vec![4], primary_page: 4 },
            ]
        );
    }

    #[test]
    fn spreads_isolate_mid_chapter_consecutive_and_cover_double_pages() {
        // cover(double), p1, p2, p3, dbl4, dbl5, p6, dbl7, p8, p9
        let pages = vec![
            landscape(0),
            portrait(1),
            portrait(2),
            portrait(3),
            landscape(4),
            double_flagged(5),
            portrait(6),
            landscape(7),
            portrait(8),
            portrait(9),
        ];

        let spreads = compute_comic_spreads(&pages, ComicReadingMode::MangaRtlSpread, true);
        assert_eq!(
            spreads,
            vec![
                ComicSpread { pages: vec![0], primary_page: 0 },
                ComicSpread { pages: vec![1, 2], primary_page: 1 },
                ComicSpread { pages: vec![3], primary_page: 3 },
                ComicSpread { pages: vec![4], primary_page: 4 },
                ComicSpread { pages: vec![5], primary_page: 5 },
                ComicSpread { pages: vec![6], primary_page: 6 },
                ComicSpread { pages: vec![7], primary_page: 7 },
                ComicSpread { pages: vec![8, 9], primary_page: 8 },
            ]
        );

        // Cover is double page with solo_cover = false must STILL stand alone.
        let no_solo = compute_comic_spreads(&pages, ComicReadingMode::ComicLtrSpread, false);
        assert_eq!(no_solo, spreads);
    }

    #[test]
    fn visual_order_reverses_pairs_only_in_rtl() {
        let pair = ComicSpread {
            pages: vec![1, 2],
            primary_page: 1,
        };
        assert_eq!(spread_visual_order(&pair, true), vec![2, 1]);
        assert_eq!(spread_visual_order(&pair, false), vec![1, 2]);

        let single = ComicSpread {
            pages: vec![0],
            primary_page: 0,
        };
        assert_eq!(spread_visual_order(&single, true), vec![0]);
        assert_eq!(spread_visual_order(&single, false), vec![0]);
    }

    #[test]
    fn navigation_lookup_and_step_spread_clamp_safely() {
        assert_eq!(spread_index_for_page(&[], 5), 0);
        assert_eq!(step_spread(&[], 5, 1), 0);

        let pages: Vec<_> = (0..6).map(portrait).collect();
        let spreads = compute_comic_spreads(&pages, ComicReadingMode::MangaRtlSpread, true);
        // spreads: [0], [1, 2], [3, 4], [5]
        assert_eq!(spread_index_for_page(&spreads, 0), 0);
        assert_eq!(spread_index_for_page(&spreads, 1), 1);
        assert_eq!(spread_index_for_page(&spreads, 2), 1);
        assert_eq!(spread_index_for_page(&spreads, 4), 2);
        assert_eq!(spread_index_for_page(&spreads, 5), 3);
        assert_eq!(spread_index_for_page(&spreads, 99), 3);

        assert_eq!(step_spread(&spreads, 0, -1), 0);
        assert_eq!(step_spread(&spreads, 0, 1), 1);
        assert_eq!(step_spread(&spreads, 2, 1), 3);
        assert_eq!(step_spread(&spreads, 2, -1), 0);
        assert_eq!(step_spread(&spreads, 3, 10), 5);
        assert_eq!(step_spread(&spreads, 5, i32::MAX), 5);
        assert_eq!(step_spread(&spreads, 5, i32::MIN), 0);
    }

    #[test]
    fn preload_page_indices_bounds_and_uniqueness() {
        assert!(preload_page_indices(0, 0, 3).is_empty());
        assert!(preload_page_indices(1, 0, 3).is_empty());
        assert_eq!(preload_page_indices(5, 0, 2), vec![1, 2]);
        assert_eq!(preload_page_indices(5, 2, 2), vec![3, 4, 1]);
        assert_eq!(preload_page_indices(5, 4, 2), vec![3]);
        assert_eq!(preload_page_indices(5, 2, 0), vec![1]);
        assert_eq!(preload_page_indices(5, 99, 2), vec![3]);

        let many = preload_page_indices(10, 4, 100);
        assert_eq!(many, vec![5, 6, 7, 8, 9, 3]);
    }

    #[test]
    fn default_mode_for_phone_tablet_desktop_and_non_finite() {
        assert_eq!(
            default_mode_for_comic(true, 390.0),
            ComicReadingMode::SinglePageRtl
        );
        assert_eq!(
            default_mode_for_comic(false, 767.9),
            ComicReadingMode::SinglePageLtr
        );
        assert_eq!(
            default_mode_for_comic(true, 768.0),
            ComicReadingMode::MangaRtlSpread
        );
        assert_eq!(
            default_mode_for_comic(false, 1280.0),
            ComicReadingMode::ComicLtrSpread
        );
        for non_finite in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                default_mode_for_comic(true, non_finite),
                ComicReadingMode::MangaRtlSpread
            );
            assert_eq!(
                default_mode_for_comic(false, non_finite),
                ComicReadingMode::ComicLtrSpread
            );
        }
    }

    #[test]
    fn zoom_clamp_and_prefs_json_roundtrip() {
        assert_eq!(clamp_comic_zoom(0), 50);
        assert_eq!(clamp_comic_zoom(49), 50);
        assert_eq!(clamp_comic_zoom(50), 50);
        assert_eq!(clamp_comic_zoom(125), 125);
        assert_eq!(clamp_comic_zoom(300), 300);
        assert_eq!(clamp_comic_zoom(999), 300);

        let prefs = ComicReaderPrefs {
            mode: ComicReadingMode::ComicLtrSpread,
            fit: ComicFitMode::FitWidth,
            solo_cover: false,
            zoom_pct: 150,
            last_page: 42,
            ..Default::default()
        };
        let json = serde_json::to_string(&prefs).expect("serialize ComicReaderPrefs");
        let back: ComicReaderPrefs =
            serde_json::from_str(&json).expect("deserialize ComicReaderPrefs");
        assert_eq!(back, prefs);

        let defaults: ComicReaderPrefs = serde_json::from_str("{}").expect("default prefs");
        assert_eq!(defaults, ComicReaderPrefs::default());
        assert_eq!(defaults.zoom_pct, 100);
        assert!(defaults.solo_cover);
    }

    #[test]
    fn continuous_horizontal_smart_fit_and_comic_format_detection() {
        assert!(ComicReadingMode::ContinuousHorizontal.is_continuous_horizontal());
        assert!(!ComicReadingMode::ContinuousHorizontal.is_spread());
        assert!(!ComicReadingMode::ContinuousHorizontal.is_webtoon());
        assert!(!ComicReadingMode::ContinuousHorizontal.is_rtl());
        assert_eq!(
            ComicReadingMode::from_key("continuous_horizontal"),
            Some(ComicReadingMode::ContinuousHorizontal)
        );
        assert_eq!(
            ComicFitMode::from_key("smart_fit"),
            Some(ComicFitMode::SmartFit)
        );
        assert!(is_comic_format("cbz"));
        assert!(is_comic_format(" CBT "));
        assert!(is_comic_format("CBR"));
        assert!(is_comic_format("Cb7"));
        assert!(!is_comic_format("EPUB"));
        assert!(!is_comic_format("PDF"));
        assert_eq!(comic_book_prefs_key(42), "genesis_comic_prefs_book_42");
    }

    #[test]
    fn tap_zone_presets_rtl_inverted_and_non_finite() {
        // Non-finite always toggles HUD.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for &preset in ComicTapZonePreset::ALL {
                assert_eq!(
                    classify_comic_tap_zone(preset, bad, 0.5, false, false),
                    ComicTapAction::ToggleHud
                );
                assert_eq!(
                    classify_comic_tap_zone(preset, 0.5, bad, true, true),
                    ComicTapAction::ToggleHud
                );
            }
        }

        // Disabled always toggles HUD.
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::Disabled, 0.1, 0.9, false, false),
            ComicTapAction::ToggleHud
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::Disabled, 0.9, 0.1, true, true),
            ComicTapAction::ToggleHud
        );

        // L-shaped (LTR): top & mid-left = Prev, center = Menu, mid-right & bottom = Next.
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::LShaped, 0.5, 0.1, false, false),
            ComicTapAction::PrevPage
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::LShaped, 0.1, 0.5, false, false),
            ComicTapAction::PrevPage
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::LShaped, 0.5, 0.5, false, false),
            ComicTapAction::ToggleHud
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::LShaped, 0.9, 0.5, false, false),
            ComicTapAction::NextPage
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::LShaped, 0.2, 0.9, false, false),
            ComicTapAction::NextPage
        );
        // L-shaped flips on RTL, flips back on RTL+inverted.
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::LShaped, 0.2, 0.9, true, false),
            ComicTapAction::PrevPage
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::LShaped, 0.2, 0.9, true, true),
            ComicTapAction::NextPage
        );

        // Kindle (LTR): top = Menu, lower-left = Prev, lower-mid/right = Next.
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::Kindle, 0.1, 0.1, false, false),
            ComicTapAction::ToggleHud
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::Kindle, 0.1, 0.7, false, false),
            ComicTapAction::PrevPage
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::Kindle, 0.5, 0.7, false, false),
            ComicTapAction::NextPage
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::Kindle, 0.5, 0.7, false, true),
            ComicTapAction::PrevPage
        );

        // Edge (LTR): left = Prev, right/bottom = Next, upper-center = Menu.
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::Edge, 0.1, 0.5, false, false),
            ComicTapAction::PrevPage
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::Edge, 0.9, 0.5, false, false),
            ComicTapAction::NextPage
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::Edge, 0.5, 0.9, false, false),
            ComicTapAction::NextPage
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::Edge, 0.5, 0.4, false, false),
            ComicTapAction::ToggleHud
        );

        // RightAndLeft: left/center/right 3-column split.
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::RightAndLeft, 0.1, 0.5, false, false),
            ComicTapAction::PrevPage
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::RightAndLeft, 0.5, 0.5, false, false),
            ComicTapAction::ToggleHud
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::RightAndLeft, 0.9, 0.5, false, false),
            ComicTapAction::NextPage
        );
        assert_eq!(
            classify_comic_tap_zone(ComicTapZonePreset::RightAndLeft, 0.9, 0.5, true, false),
            ComicTapAction::PrevPage
        );
    }

    #[test]
    fn expand_split_wide_pages_honors_rtl_and_ltr() {
        let pages = vec![portrait(0), landscape(1), portrait(2)];
        let unsplit = expand_split_wide_pages(&pages, false, true);
        assert_eq!(unsplit.len(), 3);
        assert!(unsplit.iter().all(|s| s.split.is_none()));

        let rtl = expand_split_wide_pages(&pages, true, true);
        assert_eq!(
            rtl,
            vec![
                ComicPageSlot { page_index: 0, split: None },
                ComicPageSlot { page_index: 1, split: Some(ComicSplitHalf::Right) },
                ComicPageSlot { page_index: 1, split: Some(ComicSplitHalf::Left) },
                ComicPageSlot { page_index: 2, split: None },
            ]
        );

        let ltr = expand_split_wide_pages(&pages, true, false);
        assert_eq!(
            ltr,
            vec![
                ComicPageSlot { page_index: 0, split: None },
                ComicPageSlot { page_index: 1, split: Some(ComicSplitHalf::Left) },
                ComicPageSlot { page_index: 1, split: Some(ComicSplitHalf::Right) },
                ComicPageSlot { page_index: 2, split: None },
            ]
        );
    }

    #[test]
    fn color_filter_css_helpers_and_legacy_prefs_compat() {
        let neutral = ComicColorFilter::default();
        assert_eq!(neutral.css_image_filter(), "none");
        assert!(neutral.css_overlay_style().is_none());

        let active = ComicColorFilter {
            enabled: true,
            r: 255,
            g: 180,
            b: 90,
            a: 0.25,
            blend_mode: ComicColorBlendMode::Multiply,
            brightness_pct: -20,
            grayscale: true,
            invert: true,
        };
        assert_eq!(
            active.css_image_filter(),
            "brightness(80%) grayscale(100%) invert(100%)"
        );
        assert_eq!(
            active.css_overlay_style().as_deref(),
            Some("background-color: rgba(255, 180, 90, 0.250); mix-blend-mode: multiply;")
        );

        let extreme = ComicColorFilter {
            enabled: true,
            a: f32::NAN,
            brightness_pct: -500,
            ..Default::default()
        };
        assert!(extreme.css_overlay_style().is_none());
        assert_eq!(extreme.css_image_filter(), "brightness(25%)");

        // Legacy 5-field JSON must deserialize cleanly with defaults for all Mihon fields.
        let legacy = r#"{"mode":"single_page_rtl","fit":"fit_height","solo_cover":false,"zoom_pct":120,"last_page":7}"#;
        let parsed: ComicReaderPrefs = serde_json::from_str(legacy).expect("parse legacy prefs");
        assert_eq!(parsed.mode, ComicReadingMode::SinglePageRtl);
        assert_eq!(parsed.fit, ComicFitMode::FitHeight);
        assert!(!parsed.solo_cover);
        assert_eq!(parsed.zoom_pct, 120);
        assert_eq!(parsed.last_page, 7);
        assert_eq!(parsed.tap_zone_preset, ComicTapZonePreset::LShaped);
        assert!(parsed.auto_webtoon);
        assert!(!parsed.incognito);
    }
}
