//! Multi-backend AI book cover generator with strict SVG sanitization and pure-Rust
//! procedural editorial cover rendering.
//!
//! All DTOs are unconditionally compiled and 100% WASM-safe (`--no-default-features`).
//! Under the `native` feature, [`AiCoverStudio`] orchestrates:
//! 1. Local diffusion backends (OpenAI-compatible `/v1/images/generations` and
//!    Automatic1111 `/sdapi/v1/txt2img`),
//! 2. Local LLM SVG cover generation via Ollama (Qwen4 by default), strictly sanitized
//!    with [`sanitize_svg`] and paired with a valid JPEG raster, and
//! 3. Instant deterministic pure-Rust procedural editorial covers (`image` crate JPEG + SVG).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::research::CoverArtBrief;

/// Default generated cover width in pixels (2:3 portrait book cover aspect ratio).
pub const DEFAULT_COVER_WIDTH: u32 = 600;

/// Default generated cover height in pixels (2:3 portrait book cover aspect ratio).
pub const DEFAULT_COVER_HEIGHT: u32 = 900;

/// Default diffusion inference step count.
pub const DEFAULT_COVER_STEPS: u32 = 20;

fn default_cover_width() -> u32 {
    DEFAULT_COVER_WIDTH
}

fn default_cover_height() -> u32 {
    DEFAULT_COVER_HEIGHT
}

fn default_cover_steps() -> u32 {
    DEFAULT_COVER_STEPS
}

fn default_true() -> bool {
    true
}

fn default_count() -> u8 {
    1
}

/// Cover generation backend strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverGenBackendChoice {
    #[default]
    Auto,
    LocalDiffusion,
    LlmSvg,
    Procedural,
}

impl CoverGenBackendChoice {
    pub const ALL: &'static [Self] = &[
        Self::Auto,
        Self::LocalDiffusion,
        Self::LlmSvg,
        Self::Procedural,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::LocalDiffusion => "local_diffusion",
            Self::LlmSvg => "llm_svg",
            Self::Procedural => "procedural",
        }
    }
}

impl fmt::Display for CoverGenBackendChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CoverGenBackendChoice {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "auto" => Ok(Self::Auto),
            "local_diffusion" | "diffusion" | "sd" => Ok(Self::LocalDiffusion),
            "llm_svg" | "svg" | "ollama_svg" => Ok(Self::LlmSvg),
            "procedural" | "editorial" => Ok(Self::Procedural),
            other => Err(format!("unknown cover generation backend '{other}'")),
        }
    }
}

/// Curated editorial art-direction presets for generated book covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverStylePreset {
    #[default]
    ClassicEditorial,
    PaintedIllustration,
    MinimalistSwiss,
    VintageWoodcut,
    EpicFantasySciFi,
    ArtDeco,
}

impl CoverStylePreset {
    pub const ALL: &'static [Self] = &[
        Self::ClassicEditorial,
        Self::PaintedIllustration,
        Self::MinimalistSwiss,
        Self::VintageWoodcut,
        Self::EpicFantasySciFi,
        Self::ArtDeco,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClassicEditorial => "classic_editorial",
            Self::PaintedIllustration => "painted_illustration",
            Self::MinimalistSwiss => "minimalist_swiss",
            Self::VintageWoodcut => "vintage_woodcut",
            Self::EpicFantasySciFi => "epic_fantasy_sci_fi",
            Self::ArtDeco => "art_deco",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ClassicEditorial => "Classic Editorial",
            Self::PaintedIllustration => "Painted Illustration",
            Self::MinimalistSwiss => "Minimalist Swiss",
            Self::VintageWoodcut => "Vintage Woodcut",
            Self::EpicFantasySciFi => "Epic Fantasy & Sci-Fi",
            Self::ArtDeco => "Art Deco",
        }
    }

    pub const fn style_prompt_hint(self) -> &'static str {
        match self {
            Self::ClassicEditorial => {
                "timeless literary clothbound book jacket aesthetic, refined double border framing, generous negative space, restrained noble palette"
            }
            Self::PaintedIllustration => {
                "rich atmospheric gouache and oil book illustration, layered depth, warm luminous horizon, expressive painterly brushwork"
            }
            Self::MinimalistSwiss => {
                "bold Swiss international typographic poster design, stark geometric shapes, crisp grid alignment, high-contrast color blocking"
            }
            Self::VintageWoodcut => {
                "intricate antique engraving and linocut printmaking aesthetic, fine parallel hatching, muted parchment and ink tones, classical arched border"
            }
            Self::EpicFantasySciFi => {
                "sweeping atmospheric speculative-fiction cover art, celestial light rays, monumental silhouette, deep cosmic palette with glowing accents"
            }
            Self::ArtDeco => {
                "symmetrical 1920s Art Deco geometric elegance, stepped ziggurat frame, radiating metallic gold sunburst chevrons, jewel-toned backdrop"
            }
        }
    }
}

impl fmt::Display for CoverStylePreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CoverStylePreset {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "classic_editorial" | "classic" => Ok(Self::ClassicEditorial),
            "painted_illustration" | "painted" => Ok(Self::PaintedIllustration),
            "minimalist_swiss" | "swiss" | "minimalist" => Ok(Self::MinimalistSwiss),
            "vintage_woodcut" | "woodcut" | "vintage" => Ok(Self::VintageWoodcut),
            "epic_fantasy_sci_fi" | "fantasy" | "scifi" | "sci_fi" => Ok(Self::EpicFantasySciFi),
            "art_deco" | "deco" => Ok(Self::ArtDeco),
            other => Err(format!("unknown cover style preset '{other}'")),
        }
    }
}

/// Configuration controlling cover backend selection, dimensions, and typography overlay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverGenConfig {
    #[serde(default)]
    pub backend: CoverGenBackendChoice,
    #[serde(default)]
    pub endpoint_url: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default = "default_cover_width")]
    pub width: u32,
    #[serde(default = "default_cover_height")]
    pub height: u32,
    #[serde(default = "default_cover_steps")]
    pub steps: u32,
    #[serde(default = "default_true")]
    pub overlay_typography: bool,
}

impl Default for CoverGenConfig {
    fn default() -> Self {
        Self {
            backend: CoverGenBackendChoice::Auto,
            endpoint_url: None,
            model_id: None,
            width: DEFAULT_COVER_WIDTH,
            height: DEFAULT_COVER_HEIGHT,
            steps: DEFAULT_COVER_STEPS,
            overlay_typography: true,
        }
    }
}

/// Request payload for generating 1..=4 cover candidates for a book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverGenRequest {
    pub title: String,
    pub author: String,
    #[serde(default)]
    pub series: Option<String>,
    #[serde(default)]
    pub brief: CoverArtBrief,
    #[serde(default)]
    pub style: CoverStylePreset,
    #[serde(default = "default_count")]
    pub count: u8,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub config: CoverGenConfig,
}

/// A single generated cover candidate carrying base64 JPEG bytes and optional sanitized SVG.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedCoverCandidate {
    pub candidate_id: String,
    pub backend_used: CoverGenBackendChoice,
    pub style: CoverStylePreset,
    pub prompt_used: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub svg_source: Option<String>,
    #[serde(default)]
    pub image_bytes_base64: Option<String>,
    #[serde(default)]
    pub alt_text: String,
}

/// Converts a hex RGB color (`#RRGGBB` or `#RGB`) into a warm, human-friendly screen-reader name.
pub fn describe_hex_color(hex: &str) -> String {
    let trimmed = hex.trim().trim_start_matches('#');
    let expanded = if trimmed.len() == 3 {
        let mut s = String::with_capacity(6);
        for c in trimmed.chars() {
            s.push(c);
            s.push(c);
        }
        s
    } else if trimmed.len() == 6 {
        trimmed.to_string()
    } else {
        return hex.trim().to_string();
    };
    let (Ok(r), Ok(g), Ok(b)) = (
        u8::from_str_radix(&expanded[0..2], 16),
        u8::from_str_radix(&expanded[2..4], 16),
        u8::from_str_radix(&expanded[4..6], 16),
    ) else {
        return hex.trim().to_string();
    };
    describe_rgb_color([r, g, b])
}

/// Converts an `[R, G, B]` triple into a concise, natural color description for screen readers.
pub fn describe_rgb_color(rgb: [u8; 3]) -> String {
    let r = rgb[0] as f32 / 255.0;
    let g = rgb[1] as f32 / 255.0;
    let b = rgb[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;

    if d < 0.09 {
        return if l < 0.16 {
            "obsidian black".to_string()
        } else if l < 0.34 {
            "charcoal".to_string()
        } else if l < 0.62 {
            "warm slate gray".to_string()
        } else if l < 0.84 {
            "stone gray".to_string()
        } else {
            "ivory cream".to_string()
        };
    }

    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let hue = if (max - r).abs() < f32::EPSILON {
        ((g - b) / d + if g < b { 6.0 } else { 0.0 }) * 60.0
    } else if (max - g).abs() < f32::EPSILON {
        ((b - r) / d + 2.0) * 60.0
    } else {
        ((r - g) / d + 4.0) * 60.0
    };

    if s < 0.24 {
        return if l < 0.26 {
            "deep charcoal".to_string()
        } else if l > 0.80 {
            "parchment cream".to_string()
        } else if (180.0..260.0).contains(&hue) {
            "muted slate".to_string()
        } else {
            "warm taupe".to_string()
        };
    }

    let base = match hue {
        h if !(18.0..345.0).contains(&h) => {
            if l < 0.34 {
                "burgundy"
            } else {
                "crimson"
            }
        }
        h if h < 42.0 => {
            if l < 0.38 {
                "terracotta"
            } else {
                "warm amber"
            }
        }
        h if h < 66.0 => {
            if l > 0.72 {
                "pale gold"
            } else {
                "gold"
            }
        }
        h if h < 160.0 => {
            if l < 0.28 {
                "forest green"
            } else {
                "emerald"
            }
        }
        h if h < 200.0 => {
            if l < 0.28 {
                "deep teal"
            } else {
                "teal"
            }
        }
        h if h < 252.0 => {
            if l < 0.26 {
                "midnight navy"
            } else if l < 0.48 {
                "slate blue"
            } else {
                "cerulean blue"
            }
        }
        h if h < 292.0 => {
            if l < 0.30 {
                "indigo"
            } else {
                "violet"
            }
        }
        _ => {
            if l < 0.30 {
                "plum"
            } else {
                "rose"
            }
        }
    };

    if l < 0.16 && !base.starts_with("deep ") && !base.starts_with("midnight ") && !base.starts_with("forest ") {
        format!("deep {base}")
    } else if l > 0.78 && !base.starts_with("pale ") {
        format!("soft {base}")
    } else {
        base.to_string()
    }
}

/// Formats a rich, human-friendly screen-reader alt-text description for a generated book cover.
pub fn format_cover_alt_text(
    req: &CoverGenRequest,
    backend: CoverGenBackendChoice,
    palette_names: &[String],
) -> String {
    let title = req.title.trim();
    let author = req.author.trim();
    let style_name = req.style.display_name();
    let mode = match backend {
        CoverGenBackendChoice::LocalDiffusion => "illustrated",
        CoverGenBackendChoice::LlmSvg => "vector-illustrated",
        CoverGenBackendChoice::Procedural | CoverGenBackendChoice::Auto => "editorial",
    };

    let mut header = if let Some(series) = req.series.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        format!("{style_name} {mode} book cover for '{title}' ({series}) by {author}")
    } else {
        format!("{style_name} {mode} book cover for '{title}' by {author}")
    };

    let unique_palette: Vec<&str> = {
        let mut seen = Vec::new();
        for name in palette_names {
            let trimmed = name.trim();
            if !trimmed.is_empty() && !seen.iter().any(|s: &&str| s.eq_ignore_ascii_case(trimmed)) {
                seen.push(trimmed);
            }
        }
        seen
    };
    if !unique_palette.is_empty() {
        header.push_str(&format!(", featuring a {} palette", unique_palette.join(", ")));
    }

    let motif = req.brief.focal_motif.trim();
    let composition = req.brief.composition.trim();
    match (!motif.is_empty(), !composition.is_empty()) {
        (true, true) => header.push_str(&format!(
            ", with {motif} as the focal motif in a {composition} composition."
        )),
        (true, false) => header.push_str(&format!(", depicting {motif} as the focal motif.")),
        (false, true) => header.push_str(&format!(", arranged in a {composition} composition.")),
        (false, false) => header.push('.'),
    }

    header
}

/// Builds the combined visual prompt from a [`CoverArtBrief`] and [`CoverStylePreset`].
pub fn build_cover_prompt(req: &CoverGenRequest) -> String {
    let mut parts = Vec::new();
    let visual = req.brief.visual_prompt.trim();
    if !visual.is_empty() {
        parts.push(visual.to_string());
    }
    let style_hint = req.style.style_prompt_hint();
    parts.push(style_hint.to_string());
    if !req.brief.focal_motif.trim().is_empty() {
        parts.push(format!("focal motif: {}", req.brief.focal_motif.trim()));
    }
    if !req.brief.composition.trim().is_empty() {
        parts.push(format!("composition: {}", req.brief.composition.trim()));
    }
    if !req.brief.palette_hex.is_empty() {
        parts.push(format!("color palette: {}", req.brief.palette_hex.join(", ")));
    }
    parts.push("no text, no lettering, no watermark, portrait book cover ratio".to_string());
    parts.join(", ")
}

#[cfg(feature = "native")]
mod native {
    use std::sync::Arc;
    use std::time::Duration;

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64_STD;
    use image::codecs::jpeg::JpegEncoder;
    use image::imageops::FilterType;
    use image::{Rgb, RgbImage};
    use serde_json::{Value, json};
    use voicebox_core::async_trait;

    use super::{
        CoverGenBackendChoice, CoverGenRequest, CoverStylePreset, GeneratedCoverCandidate,
        build_cover_prompt, describe_rgb_color, format_cover_alt_text,
    };
    use crate::dto::QWEN4_UNCENSORED_OLLAMA_TAG;
    use crate::ollama::{ChatMessage, DirectorBackend, OllamaClient, adaptive_num_ctx};
    use crate::research::{CoverArtBrief, sanitize_hex_color};
    use crate::session::StudioError;
    use crate::vram::VramResidencyPolicy;

    const BLOCKED_TAGS: &[&str] = &["script", "foreignobject", "iframe", "object", "embed"];

    fn is_tag_name_char(b: u8) -> bool {
        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':')
    }

    fn strip_xml_comments(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let mut rest = input;
        while let Some(start) = rest.find("<!--") {
            out.push_str(&rest[..start]);
            let after_start = &rest[start + 4..];
            if let Some(end) = after_start.find("-->") {
                rest = &after_start[end + 3..];
            } else {
                return out;
            }
        }
        out.push_str(rest);
        out
    }

    fn strip_blocked_blocks(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let bytes = input.as_bytes();
        let mut i = 0;

        while i < bytes.len() {
            if bytes[i] == b'<' {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let is_closing = j < bytes.len() && bytes[j] == b'/';
                if is_closing {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                }
                let name_start = j;
                while j < bytes.len() && is_tag_name_char(bytes[j]) {
                    j += 1;
                }
                let tag_name = input[name_start..j].to_ascii_lowercase();
                if BLOCKED_TAGS.contains(&tag_name.as_str()) {
                    // Find end of this opening/closing tag.
                    let tag_end = find_tag_end(input, j);
                    let self_closing = !is_closing
                        && input[j..tag_end].trim_end().ends_with('/');
                    if is_closing || self_closing {
                        i = (tag_end + 1).min(bytes.len());
                        continue;
                    }
                    // Skip until matching </tag_name ...> or EOF.
                    let after_open = (tag_end + 1).min(bytes.len());
                    if let Some(close_end) = find_matching_close_end(input, after_open, &tag_name) {
                        i = close_end;
                    } else {
                        break;
                    }
                    continue;
                }
            }
            let ch_len = input[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&input[i..i + ch_len]);
            i += ch_len;
        }
        out
    }

    fn find_tag_end(input: &str, start: usize) -> usize {
        let bytes = input.as_bytes();
        let mut i = start;
        let mut quote: Option<u8> = None;
        while i < bytes.len() {
            let b = bytes[i];
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'"' || b == b'\'' => quote = Some(b),
                None if b == b'>' => return i,
                None => {}
            }
            i += 1;
        }
        bytes.len()
    }

    fn find_matching_close_end(input: &str, start: usize, target: &str) -> Option<usize> {
        let bytes = input.as_bytes();
        let mut i = start;
        while i < bytes.len() {
            if bytes[i] == b'<' {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'/' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let name_start = j;
                    while j < bytes.len() && is_tag_name_char(bytes[j]) {
                        j += 1;
                    }
                    if input[name_start..j].eq_ignore_ascii_case(target) {
                        let end = find_tag_end(input, j);
                        return Some((end + 1).min(bytes.len()));
                    }
                }
            }
            i += 1;
        }
        None
    }

    fn sanitize_css_urls(value: &str) -> String {
        let mut out = String::with_capacity(value.len());
        let mut rest = value;
        loop {
            let lower = rest.to_ascii_lowercase();
            let Some(pos) = lower.find("url(") else {
                out.push_str(rest);
                break;
            };
            out.push_str(&rest[..pos]);
            let after_open = &rest[pos + 4..];
            let Some(close) = after_open.find(')') else {
                // Drop unterminated url( reference.
                break;
            };
            let raw_target = after_open[..close].trim();
            let unquoted = raw_target
                .trim_matches(|c| c == '"' || c == '\'')
                .trim();
            if unquoted.starts_with('#') {
                out.push_str(&rest[pos..pos + 4 + close + 1]);
            } else {
                out.push_str("none");
            }
            rest = &after_open[close + 1..];
        }
        out
    }

    fn is_dangerous_url(value: &str, is_href_like: bool) -> bool {
        let compact: String = value
            .chars()
            .filter(|c| !c.is_whitespace() && !c.is_control())
            .collect::<String>()
            .to_ascii_lowercase();
        if compact.starts_with("javascript:")
            || compact.starts_with("vbscript:")
            || compact.starts_with("data:text/html")
            || compact.starts_with("data:image/svg+xml")
        {
            return true;
        }
        if is_href_like
            && (compact.starts_with("http://")
                || compact.starts_with("https://")
                || compact.starts_with("//")
                || compact.starts_with("file://"))
        {
            return true;
        }
        false
    }

    fn sanitize_tag_attributes(tag_inner: &str) -> String {
        // Preserve leading tag name (and optional `/` for closing tags).
        let trimmed = tag_inner.trim();
        if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.starts_with('?') || trimmed.starts_with('!') {
            return format!("<{tag_inner}>");
        }
        let self_closing = trimmed.ends_with('/');
        let body = if self_closing {
            trimmed[..trimmed.len() - 1].trim_end()
        } else {
            trimmed
        };

        let bytes = body.as_bytes();
        let mut i = 0;
        while i < bytes.len() && is_tag_name_char(bytes[i]) {
            i += 1;
        }
        let tag_name = &body[..i];
        let mut out = String::with_capacity(tag_inner.len() + 2);
        out.push('<');
        out.push_str(tag_name);

        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let attr_start = i;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'='
                && bytes[i] != b'/'
            {
                i += 1;
            }
            if i == attr_start {
                i += 1;
                continue;
            }
            let attr_name = &body[attr_start..i];
            let attr_lower = attr_name.to_ascii_lowercase();

            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }

            let (has_value, raw_value, quote_char) = if i < bytes.len() && bytes[i] == b'=' {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                    let q = bytes[i];
                    i += 1;
                    let vstart = i;
                    while i < bytes.len() && bytes[i] != q {
                        i += 1;
                    }
                    let val = &body[vstart..i];
                    if i < bytes.len() {
                        i += 1;
                    }
                    (true, val, q as char)
                } else {
                    let vstart = i;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    (true, &body[vstart..i], '"')
                }
            } else {
                (false, "", '"')
            };

            // Drop all inline event handlers (`on*`).
            if attr_lower.starts_with("on") && attr_lower.len() > 2 {
                continue;
            }
            // Drop dangerous or external href/xlink:href/src/action/formaction values.
            let is_href_like = matches!(
                attr_lower.as_str(),
                "href" | "xlink:href" | "src" | "action" | "formaction" | "data"
            );
            if has_value && is_dangerous_url(raw_value, is_href_like) {
                continue;
            }

            let final_value = if has_value {
                if raw_value.to_ascii_lowercase().contains("url(") {
                    sanitize_css_urls(raw_value)
                } else {
                    raw_value.to_string()
                }
            } else {
                String::new()
            };

            out.push(' ');
            out.push_str(attr_name);
            if has_value {
                out.push('=');
                out.push(quote_char);
                out.push_str(&final_value);
                out.push(quote_char);
            }
        }

        if self_closing {
            out.push_str("/>");
        } else {
            out.push('>');
        }
        out
    }

    fn sanitize_svg_once(raw: &str) -> String {
        let no_comments = strip_xml_comments(raw);
        let no_blocks = strip_blocked_blocks(&no_comments);
        let mut out = String::with_capacity(no_blocks.len());
        let bytes = no_blocks.as_bytes();
        let mut i = 0;

        while i < bytes.len() {
            if bytes[i] == b'<' {
                let end = find_tag_end(&no_blocks, i + 1);
                if end < bytes.len() {
                    let inner = &no_blocks[i + 1..end];
                    out.push_str(&sanitize_tag_attributes(inner));
                    i = end + 1;
                    continue;
                }
            }
            let ch_len = no_blocks[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&no_blocks[i..i + ch_len]);
            i += ch_len;
        }
        out
    }

    /// Strictly sanitizes untrusted SVG markup for safe inline display and storage.
    ///
    /// Strips `<script>`, `<foreignObject>`, `<iframe>`, `<object>`, `<embed>`, XML comments,
    /// any `on*=` event handler attributes, `javascript:`/`vbscript:`/`data:text/html` URLs,
    /// external `http://`/`https://`/`//` `href`/`xlink:href`/`src` links, and non-fragment
    /// CSS `url(...)` references while keeping vector shapes, gradients, and `<text>`.
    pub fn sanitize_svg(raw: &str) -> String {
        let mut current = raw.to_string();
        for _ in 0..3 {
            let next = sanitize_svg_once(&current);
            if next == current {
                return next;
            }
            current = next;
        }
        current
    }

    /// Extracts an `<svg ...>...</svg>` element from LLM output that may include markdown fences.
    pub fn extract_svg_fragment(raw: &str) -> Option<&str> {
        let lower = raw.to_ascii_lowercase();
        let start = lower.find("<svg")?;
        let end_tag = lower[start..].rfind("</svg>")?;
        Some(&raw[start..start + end_tag + 6])
    }

    /// Mockable local diffusion HTTP transport returning raw PNG or JPEG bytes.
    #[async_trait]
    pub trait DiffusionTransport: Send + Sync {
        #[allow(clippy::too_many_arguments)]
        async fn generate(
            &self,
            endpoint_url: &str,
            model_id: Option<&str>,
            prompt: &str,
            negative_prompt: &str,
            width: u32,
            height: u32,
            steps: u32,
            seed: u64,
        ) -> Result<Vec<u8>, StudioError>;
    }

    /// HTTP diffusion transport supporting both OpenAI `/v1/images/generations` and
    /// Automatic1111 `/sdapi/v1/txt2img`.
    #[derive(Debug, Clone)]
    pub struct HttpDiffusionTransport {
        http: reqwest::Client,
    }

    impl HttpDiffusionTransport {
        pub fn new(timeout: Duration) -> Result<Self, StudioError> {
            let http = reqwest::Client::builder()
                .timeout(timeout)
                .build()
                .map_err(|e| {
                    StudioError::Synthesis(format!("failed to build diffusion HTTP client: {e}"))
                })?;
            Ok(Self { http })
        }

        pub fn default_client() -> Result<Self, StudioError> {
            Self::new(Duration::from_secs(120))
        }

        fn decode_b64_image(raw: &str) -> Result<Vec<u8>, StudioError> {
            let trimmed = raw.trim();
            let payload = if let Some((_, rest)) = trimmed.split_once(";base64,") {
                rest
            } else {
                trimmed
            };
            BASE64_STD.decode(payload).map_err(|e| {
                StudioError::Synthesis(format!("failed to decode base64 diffusion image: {e}"))
            })
        }

        #[allow(clippy::too_many_arguments)]
        async fn call_openai(
            &self,
            url: &str,
            model_id: Option<&str>,
            prompt: &str,
            width: u32,
            height: u32,
        ) -> Result<Vec<u8>, (u16, StudioError)> {
            let mut body = json!({
                "prompt": prompt,
                "size": format!("{width}x{height}"),
                "n": 1,
                "response_format": "b64_json",
            });
            if let Some(m) = model_id.map(str::trim).filter(|s| !s.is_empty()) {
                body["model"] = Value::String(m.to_string());
            }
            let resp = self.http.post(url).json(&body).send().await.map_err(|e| {
                (
                    0,
                    StudioError::Synthesis(format!("OpenAI diffusion request failed: {e}")),
                )
            })?;
            let status = resp.status();
            if !status.is_success() {
                return Err((
                    status.as_u16(),
                    StudioError::Synthesis(format!(
                        "OpenAI diffusion endpoint returned HTTP {status}"
                    )),
                ));
            }
            let json_body: Value = resp.json().await.map_err(|e| {
                (
                    status.as_u16(),
                    StudioError::Synthesis(format!("invalid OpenAI diffusion response: {e}")),
                )
            })?;
            let b64 = json_body
                .get("data")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|item| item.get("b64_json"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    (
                        status.as_u16(),
                        StudioError::Synthesis(
                            "OpenAI diffusion response missing data[0].b64_json".to_string(),
                        ),
                    )
                })?;
            Self::decode_b64_image(b64).map_err(|e| (status.as_u16(), e))
        }

        #[allow(clippy::too_many_arguments)]
        async fn call_a1111(
            &self,
            url: &str,
            prompt: &str,
            negative_prompt: &str,
            width: u32,
            height: u32,
            steps: u32,
            seed: u64,
        ) -> Result<Vec<u8>, StudioError> {
            let body = json!({
                "prompt": prompt,
                "negative_prompt": negative_prompt,
                "width": width,
                "height": height,
                "steps": steps,
                "seed": (seed % (i64::MAX as u64)) as i64,
            });
            let resp = self
                .http
                .post(url)
                .json(&body)
                .send()
                .await
                .map_err(|e| StudioError::Synthesis(format!("A1111 request failed: {e}")))?;
            if !resp.status().is_success() {
                return Err(StudioError::Synthesis(format!(
                    "A1111 endpoint returned HTTP {}",
                    resp.status()
                )));
            }
            let json_body: Value = resp
                .json()
                .await
                .map_err(|e| StudioError::Synthesis(format!("invalid A1111 response: {e}")))?;
            let b64 = json_body
                .get("images")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    StudioError::Synthesis("A1111 response missing images[0]".to_string())
                })?;
            Self::decode_b64_image(b64)
        }
    }

    #[async_trait]
    impl DiffusionTransport for HttpDiffusionTransport {
        async fn generate(
            &self,
            endpoint_url: &str,
            model_id: Option<&str>,
            prompt: &str,
            negative_prompt: &str,
            width: u32,
            height: u32,
            steps: u32,
            seed: u64,
        ) -> Result<Vec<u8>, StudioError> {
            let trimmed = endpoint_url.trim().trim_end_matches('/');
            if trimmed.is_empty() {
                return Err(StudioError::Synthesis(
                    "diffusion endpoint_url is empty".to_string(),
                ));
            }
            if trimmed.ends_with("/sdapi/v1/txt2img") {
                return self
                    .call_a1111(trimmed, prompt, negative_prompt, width, height, steps, seed)
                    .await;
            }
            if trimmed.ends_with("/v1/images/generations") {
                return self
                    .call_openai(trimmed, model_id, prompt, width, height)
                    .await
                    .map_err(|(_, e)| e);
            }

            let openai_url = format!("{trimmed}/v1/images/generations");
            match self
                .call_openai(&openai_url, model_id, prompt, width, height)
                .await
            {
                Ok(bytes) => Ok(bytes),
                Err((404 | 405, _)) => {
                    let a1111_url = format!("{trimmed}/sdapi/v1/txt2img");
                    self.call_a1111(
                        &a1111_url,
                        prompt,
                        negative_prompt,
                        width,
                        height,
                        steps,
                        seed,
                    )
                    .await
                }
                Err((_, e)) => Err(e),
            }
        }
    }

    /// Mockable backend asking an LLM to synthesize a bespoke SVG book cover.
    #[async_trait]
    pub trait SvgCoverBackend: Send + Sync {
        async fn generate_svg(
            &self,
            req: &CoverGenRequest,
            prompt: &str,
            candidate_index: u8,
            seed: u64,
        ) -> Result<String, StudioError>;
    }

    /// Ollama-backed SVG cover generator reusing [`OllamaClient`] and Qwen4 by default.
    pub struct OllamaSvgCoverBackend {
        backend: Arc<dyn DirectorBackend>,
        model: String,
        policy: VramResidencyPolicy,
        num_predict: u32,
    }

    impl OllamaSvgCoverBackend {
        pub fn new(client: OllamaClient) -> Self {
            Self::with_backend(Arc::new(client))
        }

        pub fn with_backend(backend: Arc<dyn DirectorBackend>) -> Self {
            Self {
                backend,
                model: QWEN4_UNCENSORED_OLLAMA_TAG.to_string(),
                policy: VramResidencyPolicy::default(),
                num_predict: 2048,
            }
        }

        pub fn with_model(mut self, model: impl Into<String>) -> Self {
            self.model = model.into();
            self
        }

        pub fn with_policy(mut self, policy: VramResidencyPolicy) -> Self {
            self.policy = policy;
            self
        }
    }

    #[async_trait]
    impl SvgCoverBackend for OllamaSvgCoverBackend {
        async fn generate_svg(
            &self,
            req: &CoverGenRequest,
            prompt: &str,
            candidate_index: u8,
            seed: u64,
        ) -> Result<String, StudioError> {
            let w = req.config.width.clamp(64, 4096);
            let h = req.config.height.clamp(64, 4096);
            let schema = json!({
                "type": "object",
                "properties": {
                    "svg": { "type": "string" }
                },
                "required": ["svg"],
                "additionalProperties": false
            });
            let messages = vec![
                ChatMessage::system(
                    "You are an editorial book cover vector designer. Return JSON with a single \
\"svg\" string containing a valid, self-contained SVG document (no scripts, no foreignObject, \
no event handlers, no external links). Use clean layered gradients, geometric motifs, \
decorative framing, and balanced serif/sans typography.",
                ),
                ChatMessage::user(format!(
                    "Design variant #{idx} (seed {seed}) for a {w}x{h} SVG book cover.\n\
Title: {title}\nAuthor: {author}\nSeries: {series}\nStyle: {style}\nPalette: {palette}\n\
Focal Motif: {motif}\nArt Direction: {prompt}",
                    idx = candidate_index + 1,
                    title = req.title.trim(),
                    author = req.author.trim(),
                    series = req.series.as_deref().unwrap_or("standalone"),
                    style = req.style.display_name(),
                    palette = req.brief.palette_hex.join(", "),
                    motif = req.brief.focal_motif.trim(),
                )),
            ];
            let num_ctx = adaptive_num_ctx(&messages, self.num_predict);
            let keep_alive = self.policy.active_keep_alive();
            let raw = self
                .backend
                .chat_json(
                    &self.model,
                    &messages,
                    &schema,
                    self.num_predict,
                    num_ctx,
                    &keep_alive,
                )
                .await?;
            let svg_raw = if let Ok(v) = serde_json::from_str::<Value>(raw.trim()) {
                v.get("svg")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or(raw)
            } else {
                raw
            };
            let fragment = extract_svg_fragment(&svg_raw).unwrap_or(&svg_raw);
            let clean = sanitize_svg(fragment);
            if !clean.to_ascii_lowercase().contains("<svg") {
                return Err(StudioError::Synthesis(
                    "LLM SVG backend did not return a valid <svg> element".to_string(),
                ));
            }
            Ok(clean)
        }
    }

    // -----------------------------------------------------------------------
    // Deterministic PRNG & color helpers
    // -----------------------------------------------------------------------

    #[derive(Clone, Copy)]
    struct Rng(u64);

    impl Rng {
        fn new(seed: u64) -> Self {
            Self(seed ^ 0x9E37_79B9_7F4A_7C15)
        }

        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn next_f32(&mut self) -> f32 {
            ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32)
        }
    }

    fn fnv1a_seed(title: &str, author: &str) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for b in title.bytes().chain(*b"|").chain(author.bytes()) {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash
    }

    fn parse_hex_rgb(hex: &str) -> Option<[u8; 3]> {
        let norm = sanitize_hex_color(hex)?;
        let h = &norm[1..];
        let r = u8::from_str_radix(&h[0..2], 16).ok()?;
        let g = u8::from_str_radix(&h[2..4], 16).ok()?;
        let b = u8::from_str_radix(&h[4..6], 16).ok()?;
        Some([r, g, b])
    }

    fn rgb_to_hex(c: [u8; 3]) -> String {
        format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
    }

    fn lerp_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
        let t = t.clamp(0.0, 1.0);
        [
            (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t)
                .round()
                .clamp(0.0, 255.0) as u8,
            (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t)
                .round()
                .clamp(0.0, 255.0) as u8,
            (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t)
                .round()
                .clamp(0.0, 255.0) as u8,
        ]
    }

    fn luminance(c: [u8; 3]) -> f32 {
        0.2126 * c[0] as f32 + 0.7152 * c[1] as f32 + 0.0722 * c[2] as f32
    }

    fn style_default_palette(style: CoverStylePreset, variant: usize) -> [[u8; 3]; 4] {
        let sets: &[[[u8; 3]; 4]] = match style {
            CoverStylePreset::ClassicEditorial => &[
                [[23, 37, 58], [48, 72, 98], [234, 226, 210], [202, 165, 68]],
                [[56, 24, 34], [92, 42, 54], [240, 232, 218], [212, 175, 92]],
                [[26, 48, 40], [52, 86, 72], [238, 233, 220], [198, 162, 74]],
            ],
            CoverStylePreset::PaintedIllustration => &[
                [[28, 44, 74], [196, 114, 74], [245, 222, 179], [235, 168, 92]],
                [[36, 56, 68], [108, 138, 112], [242, 234, 212], [216, 146, 86]],
            ],
            CoverStylePreset::MinimalistSwiss => &[
                [[242, 238, 228], [20, 20, 22], [208, 52, 44], [24, 78, 119]],
                [[18, 22, 28], [244, 240, 232], [230, 126, 34], [52, 116, 148]],
            ],
            CoverStylePreset::VintageWoodcut => &[
                [[226, 212, 184], [164, 142, 108], [42, 34, 26], [122, 58, 38]],
                [[218, 212, 198], [136, 128, 110], [32, 30, 28], [86, 64, 44]],
            ],
            CoverStylePreset::EpicFantasySciFi => &[
                [[10, 16, 38], [38, 64, 120], [232, 240, 255], [96, 212, 240]],
                [[26, 12, 42], [94, 40, 102], [248, 236, 216], [240, 176, 84]],
            ],
            CoverStylePreset::ArtDeco => &[
                [[16, 32, 42], [28, 62, 74], [244, 234, 210], [214, 178, 86]],
                [[22, 20, 28], [58, 42, 52], [246, 236, 214], [218, 182, 92]],
            ],
        };
        sets[variant % sets.len()]
    }

    fn resolve_palette(brief: &CoverArtBrief, style: CoverStylePreset, seed: u64) -> [[u8; 3]; 4] {
        let fallback = style_default_palette(style, seed as usize);
        let parsed: Vec<[u8; 3]> = brief
            .palette_hex
            .iter()
            .filter_map(|h| parse_hex_rgb(h))
            .collect();
        if parsed.is_empty() {
            return fallback;
        }
        [
            parsed[0],
            parsed.get(1).copied().unwrap_or(fallback[1]),
            parsed.get(2).copied().unwrap_or(fallback[2]),
            parsed.get(3).copied().unwrap_or(fallback[3]),
        ]
    }

    // -----------------------------------------------------------------------
    // Pixel drawing primitives
    // -----------------------------------------------------------------------

    fn blend_pixel(img: &mut RgbImage, x: i32, y: i32, color: [u8; 3], alpha: f32) {
        if x < 0 || y < 0 {
            return;
        }
        let (ux, uy) = (x as u32, y as u32);
        if ux >= img.width() || uy >= img.height() {
            return;
        }
        let a = alpha.clamp(0.0, 1.0);
        let dst = img.get_pixel(ux, uy).0;
        let out = lerp_rgb(dst, color, a);
        img.put_pixel(ux, uy, Rgb(out));
    }

    fn fill_rect(img: &mut RgbImage, x: i32, y: i32, w: i32, h: i32, color: [u8; 3], alpha: f32) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(img.width() as i32);
        let y1 = (y + h).min(img.height() as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                blend_pixel(img, px, py, color, alpha);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stroke_rect(
        img: &mut RgbImage,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        t: i32,
        color: [u8; 3],
        alpha: f32,
    ) {
        fill_rect(img, x, y, w, t, color, alpha);
        fill_rect(img, x, y + h - t, w, t, color, alpha);
        fill_rect(img, x, y, t, h, color, alpha);
        fill_rect(img, x + w - t, y, t, h, color, alpha);
    }

    fn fill_circle(
        img: &mut RgbImage,
        cx: f32,
        cy: f32,
        r: f32,
        color: [u8; 3],
        alpha: f32,
    ) {
        let x0 = (cx - r - 1.0).floor().max(0.0) as i32;
        let y0 = (cy - r - 1.0).floor().max(0.0) as i32;
        let x1 = (cx + r + 1.0).ceil().min(img.width() as f32) as i32;
        let y1 = (cy + r + 1.0).ceil().min(img.height() as f32) as i32;
        for py in y0..y1 {
            for px in x0..x1 {
                let d = ((px as f32 - cx).powi(2) + (py as f32 - cy).powi(2)).sqrt();
                if d <= r + 0.5 {
                    let edge = (r + 0.5 - d).clamp(0.0, 1.0);
                    blend_pixel(img, px, py, color, alpha * edge);
                }
            }
        }
    }

    fn stroke_circle(
        img: &mut RgbImage,
        cx: f32,
        cy: f32,
        r: f32,
        thickness: f32,
        color: [u8; 3],
        alpha: f32,
    ) {
        let half = thickness * 0.5;
        let x0 = (cx - r - half - 1.0).floor().max(0.0) as i32;
        let y0 = (cy - r - half - 1.0).floor().max(0.0) as i32;
        let x1 = (cx + r + half + 1.0).ceil().min(img.width() as f32) as i32;
        let y1 = (cy + r + half + 1.0).ceil().min(img.height() as f32) as i32;
        for py in y0..y1 {
            for px in x0..x1 {
                let d = ((px as f32 - cx).powi(2) + (py as f32 - cy).powi(2)).sqrt();
                let dist = (d - r).abs();
                if dist <= half + 0.7 {
                    let edge = (half + 0.7 - dist).clamp(0.0, 1.0);
                    blend_pixel(img, px, py, color, alpha * edge);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_line(
        img: &mut RgbImage,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        thickness: f32,
        color: [u8; 3],
        alpha: f32,
    ) {
        let dx = x1 - x0;
        let dy = y1 - y0;
        let steps = dx.abs().max(dy.abs()).ceil() as i32;
        let half = (thickness * 0.5).max(0.5);
        for s in 0..=steps {
            let t = if steps == 0 {
                0.0
            } else {
                s as f32 / steps as f32
            };
            let px = x0 + dx * t;
            let py = y0 + dy * t;
            let ix0 = (px - half).floor() as i32;
            let ix1 = (px + half).ceil() as i32;
            let iy0 = (py - half).floor() as i32;
            let iy1 = (py + half).ceil() as i32;
            for yy in iy0..=iy1 {
                for xx in ix0..=ix1 {
                    let d = ((xx as f32 - px).powi(2) + (yy as f32 - py).powi(2)).sqrt();
                    if d <= half + 0.4 {
                        blend_pixel(img, xx, yy, color, alpha * (1.0 - d / (half + 0.9)).max(0.15));
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_diamond(
        img: &mut RgbImage,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        color: [u8; 3],
        alpha: f32,
        filled: bool,
    ) {
        if filled {
            let y0 = (cy - ry).floor().max(0.0) as i32;
            let y1 = (cy + ry).ceil().min(img.height() as f32) as i32;
            for py in y0..y1 {
                let frac = 1.0 - ((py as f32 - cy).abs() / ry.max(1.0));
                if frac >= 0.0 {
                    let span = rx * frac;
                    let x0 = (cx - span).floor().max(0.0) as i32;
                    let x1 = (cx + span).ceil().min(img.width() as f32) as i32;
                    for px in x0..x1 {
                        blend_pixel(img, px, py, color, alpha);
                    }
                }
            }
        } else {
            draw_line(img, cx, cy - ry, cx + rx, cy, 2.0, color, alpha);
            draw_line(img, cx + rx, cy, cx, cy + ry, 2.0, color, alpha);
            draw_line(img, cx, cy + ry, cx - rx, cy, 2.0, color, alpha);
            draw_line(img, cx - rx, cy, cx, cy - ry, 2.0, color, alpha);
        }
    }

    // -----------------------------------------------------------------------
    // Built-in 5x7 bitmap font (zero external font files required)
    // -----------------------------------------------------------------------

    fn glyph_5x7(ch: char) -> [u8; 7] {
        match ch.to_ascii_uppercase() {
            'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
            'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
            'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
            'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
            'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
            'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
            'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
            'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
            'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
            'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
            'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
            'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
            'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
            'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
            'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
            'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
            'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
            'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
            'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
            'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
            'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
            'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
            'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
            'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
            'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
            'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
            '0' => [0b01110, 0b10011, 0b10101, 0b10101, 0b11001, 0b10001, 0b01110],
            '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
            '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
            '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
            '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
            '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
            '6' => [0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
            '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
            '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
            '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
            '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
            ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000],
            ':' => [0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b01100, 0b00000],
            ';' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b01000],
            '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
            '?' => [0b01110, 0b10001, 0b00001, 0b00110, 0b00100, 0b00000, 0b00100],
            '\'' | '’' => [0b00100, 0b00100, 0b01000, 0b00000, 0b00000, 0b00000, 0b00000],
            '-' | '–' | '—' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
            '&' => [0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101],
            '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
            ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
            '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
            '#' => [0b01010, 0b11111, 0b01010, 0b01010, 0b11111, 0b01010, 0b00000],
            _ => [0b00000; 7],
        }
    }

    fn wrap_words(text: &str, max_chars: usize) -> Vec<String> {
        let max_chars = max_chars.max(4);
        let mut lines = Vec::new();
        let mut current = String::new();
        for word in text.split_whitespace() {
            if current.is_empty() {
                if word.chars().count() > max_chars {
                    let mut chunk = String::new();
                    for ch in word.chars() {
                        chunk.push(ch);
                        if chunk.chars().count() >= max_chars {
                            lines.push(chunk);
                            chunk = String::new();
                        }
                    }
                    if !chunk.is_empty() {
                        current = chunk;
                    }
                } else {
                    current.push_str(word);
                }
            } else if current.chars().count() + 1 + word.chars().count() <= max_chars {
                current.push(' ');
                current.push_str(word);
            } else {
                lines.push(current);
                current = word.to_string();
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
        lines
    }

    fn draw_text_centered(
        img: &mut RgbImage,
        text: &str,
        cy: i32,
        scale: i32,
        tracking: i32,
        color: [u8; 3],
        shadow: Option<[u8; 3]>,
    ) {
        let upper: Vec<char> = text.chars().collect();
        if upper.is_empty() {
            return;
        }
        let glyph_w = 5 * scale;
        let step = glyph_w + tracking;
        let total_w = (upper.len() as i32) * step - tracking;
        let mut x = (img.width() as i32 - total_w) / 2;

        for ch in upper {
            let rows = glyph_5x7(ch);
            for (ry, bits) in rows.iter().enumerate() {
                for rx in 0..5 {
                    if (bits >> (4 - rx)) & 1 == 1 {
                        let px = x + rx * scale;
                        let py = cy + (ry as i32) * scale;
                        if let Some(sh) = shadow {
                            fill_rect(img, px + scale.max(2) / 2, py + scale.max(2) / 2, scale, scale, sh, 0.55);
                        }
                        fill_rect(img, px, py, scale, scale, color, 1.0);
                    }
                }
            }
            x += step;
        }
    }

    fn render_typography_overlay(
        img: &mut RgbImage,
        req: &CoverGenRequest,
        ink: [u8; 3],
        accent: [u8; 3],
        shadow: [u8; 3],
    ) {
        let w = img.width() as i32;
        let h = img.height() as i32;
        let min_dim = w.min(h) as f32;

        // Series eyebrow (optional)
        if let Some(series) = req.series.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let s_scale = ((min_dim / 260.0).round() as i32).max(2);
            let s_text = series.to_ascii_uppercase();
            let s_y = (h as f32 * 0.085) as i32;
            draw_text_centered(img, &s_text, s_y, s_scale, s_scale + 2, accent, Some(shadow));
        }

        // Title block
        let title_upper = req.title.trim().to_ascii_uppercase();
        let max_title_chars = if title_upper.len() <= 14 { 12 } else { 15 };
        let title_lines: Vec<String> = wrap_words(&title_upper, max_title_chars)
            .into_iter()
            .take(4)
            .collect();
        let longest = title_lines.iter().map(|l| l.chars().count()).max().unwrap_or(1);
        let avail_w = (w as f32 * 0.80) as i32;
        let raw_scale = (avail_w / ((longest as i32 * 6).max(1))).clamp(3, 8);
        let t_tracking = (raw_scale / 2).max(2);
        let line_h = 7 * raw_scale + raw_scale * 3;
        let mut t_y = (h as f32 * 0.14) as i32;
        for line in &title_lines {
            draw_text_centered(img, line, t_y, raw_scale, t_tracking, ink, Some(shadow));
            t_y += line_h;
        }

        // Divider rule under title
        let rule_y = t_y + (h as f32 * 0.015) as i32;
        let rule_w = (w as f32 * 0.24) as i32;
        fill_rect(img, (w - rule_w) / 2, rule_y, rule_w, 2.max(raw_scale / 2), accent, 0.9);

        // Author block near bottom
        let author_upper = req.author.trim().to_ascii_uppercase();
        if !author_upper.is_empty() {
            let a_lines: Vec<String> = wrap_words(&author_upper, 22).into_iter().take(2).collect();
            let a_scale = ((min_dim / 210.0).round() as i32).clamp(2, 4);
            let a_line_h = 7 * a_scale + a_scale * 2;
            let mut a_y = (h as f32 * 0.85) as i32 - ((a_lines.len() as i32 - 1) * a_line_h);
            for line in &a_lines {
                draw_text_centered(img, line, a_y, a_scale, a_scale + 1, ink, Some(shadow));
                a_y += a_line_h;
            }
        }
    }

    fn encode_jpeg(img: &RgbImage, quality: u8) -> Result<Vec<u8>, StudioError> {
        let mut buf = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut buf, quality);
        encoder
            .encode_image(img)
            .map_err(|e| StudioError::Synthesis(format!("failed to encode cover JPEG: {e}")))?;
        Ok(buf)
    }

    /// Deterministically renders a print-style procedural editorial book cover as valid JPEG bytes.
    pub fn render_procedural_cover_jpeg(req: &CoverGenRequest, seed: u64) -> Result<Vec<u8>, StudioError> {
        let w = req.config.width.clamp(64, 4096);
        let h = req.config.height.clamp(64, 4096);
        let palette = resolve_palette(&req.brief, req.style, seed);
        let [primary, secondary, paper, accent] = palette;
        let mut rng = Rng::new(seed);
        let mut img = RgbImage::new(w, h);

        // Base multi-stop gradient with subtle paper/film grain.
        let wf = w as f32;
        let hf = h as f32;
        let angle_bias = (rng.next_f32() - 0.5) * 0.35;
        for y in 0..h {
            let ty = y as f32 / hf;
            for x in 0..w {
                let tx = x as f32 / wf;
                let t = (ty + (tx - 0.5) * angle_bias).clamp(0.0, 1.0);
                let mut col = lerp_rgb(primary, secondary, t);
                // Subtle vignette near corners.
                let dx = (tx - 0.5) * 2.0;
                let dy = (ty - 0.5) * 2.0;
                let vig = (dx * dx + dy * dy).sqrt().clamp(0.0, 1.5);
                if vig > 0.65 {
                    let darken = (vig - 0.65) * 0.22;
                    col = lerp_rgb(col, [10, 12, 16], darken);
                }
                // Deterministic subtle texture grain.
                let grain = ((rng.next_u64() % 11) as i16) - 5;
                let p = [
                    (col[0] as i16 + grain).clamp(0, 255) as u8,
                    (col[1] as i16 + grain).clamp(0, 255) as u8,
                    (col[2] as i16 + grain).clamp(0, 255) as u8,
                ];
                img.put_pixel(x, y, Rgb(p));
            }
        }

        let cx = wf * 0.5;
        let cy = hf * 0.54;
        let min_d = wf.min(hf);

        match req.style {
            CoverStylePreset::ClassicEditorial => {
                let m = (min_d * 0.055) as i32;
                stroke_rect(&mut img, m, m, w as i32 - 2 * m, h as i32 - 2 * m, 3, accent, 0.85);
                let m2 = m + 10;
                stroke_rect(&mut img, m2, m2, w as i32 - 2 * m2, h as i32 - 2 * m2, 1, paper, 0.45);
                let r = min_d * 0.20;
                stroke_circle(&mut img, cx, cy, r, 2.5, accent, 0.82);
                stroke_circle(&mut img, cx, cy, r * 0.82, 1.2, paper, 0.50);
                draw_diamond(&mut img, cx, cy, r * 0.52, r * 0.68, accent, 0.72, false);
                draw_diamond(&mut img, cx, cy, r * 0.28, r * 0.36, accent, 0.42, true);
                fill_circle(&mut img, cx, cy, r * 0.09, paper, 0.88);
            }
            CoverStylePreset::PaintedIllustration => {
                // Luminous radial celestial halo + layered horizon hills.
                for step in (1..=8).rev() {
                    let frac = step as f32 / 8.0;
                    fill_circle(&mut img, cx, hf * 0.50, min_d * 0.36 * frac, paper, 0.055);
                }
                fill_circle(&mut img, cx, hf * 0.50, min_d * 0.13, paper, 0.85);
                let hill_colors = [
                    lerp_rgb(secondary, primary, 0.35),
                    lerp_rgb(primary, [12, 18, 28], 0.38),
                    lerp_rgb(primary, [8, 10, 16], 0.65),
                ];
                for (idx, hc) in hill_colors.iter().enumerate() {
                    let base_y = hf * (0.60 + idx as f32 * 0.085);
                    let freq = 0.008 + idx as f32 * 0.003;
                    let phase = seed as f32 * 0.7 + idx as f32 * 1.9;
                    let amp = min_d * (0.075 - idx as f32 * 0.015);
                    for x in 0..w {
                        let ridge = base_y + (x as f32 * freq + phase).sin() * amp;
                        for y in (ridge.max(0.0) as u32)..h {
                            blend_pixel(&mut img, x as i32, y as i32, *hc, 0.92);
                        }
                    }
                }
            }
            CoverStylePreset::MinimalistSwiss => {
                let block_h = (hf * 0.40) as i32;
                fill_rect(&mut img, 0, (hf * 0.42) as i32, w as i32, block_h, secondary, 0.95);
                fill_circle(&mut img, wf * 0.36, hf * 0.56, min_d * 0.22, accent, 0.95);
                fill_circle(&mut img, wf * 0.64, hf * 0.60, min_d * 0.16, paper, 0.92);
                fill_rect(&mut img, (wf * 0.08) as i32, (hf * 0.78) as i32, (wf * 0.84) as i32, 4, accent, 0.95);
                fill_rect(&mut img, (wf * 0.08) as i32, (hf * 0.09) as i32, (wf * 0.18) as i32, 6, accent, 0.95);
            }
            CoverStylePreset::VintageWoodcut => {
                // Fine horizontal engraving hatch lines.
                for y in (0..h).step_by(5) {
                    fill_rect(&mut img, 0, y as i32, w as i32, 1, paper, 0.09);
                }
                let m = (min_d * 0.06) as i32;
                stroke_rect(&mut img, m, m, w as i32 - 2 * m, h as i32 - 2 * m, 5, accent, 0.85);
                // Sunburst rays from center crest.
                let ray_count = 16;
                for i in 0..ray_count {
                    let ang = (i as f32 / ray_count as f32) * std::f32::consts::TAU;
                    let x2 = cx + ang.cos() * min_d * 0.30;
                    let y2 = cy + ang.sin() * min_d * 0.30;
                    draw_line(&mut img, cx, cy, x2, y2, 1.5, accent, 0.55);
                }
                fill_circle(&mut img, cx, cy, min_d * 0.10, paper, 0.92);
                stroke_circle(&mut img, cx, cy, min_d * 0.12, 3.0, accent, 0.90);
            }
            CoverStylePreset::EpicFantasySciFi => {
                // Crisp starfield dust motes.
                for _ in 0..110 {
                    let sx = (rng.next_f32() * wf) as i32;
                    let sy = (rng.next_f32() * hf * 0.85) as i32;
                    let sr = if rng.next_f32() > 0.82 { 2.0 } else { 1.0 };
                    fill_circle(&mut img, sx as f32, sy as f32, sr, paper, 0.35 + rng.next_f32() * 0.55);
                }
                // Orbital concentric rings + central glowing planet/monolith.
                stroke_circle(&mut img, cx, cy, min_d * 0.28, 1.6, accent, 0.55);
                stroke_circle(&mut img, cx, cy, min_d * 0.21, 2.6, accent, 0.82);
                fill_circle(&mut img, cx, cy, min_d * 0.12, secondary, 0.96);
                fill_circle(&mut img, cx - min_d * 0.03, cy - min_d * 0.03, min_d * 0.075, paper, 0.28);
                draw_diamond(&mut img, cx, cy, min_d * 0.07, min_d * 0.20, accent, 0.80, false);
            }
            CoverStylePreset::ArtDeco => {
                let m = (min_d * 0.045) as i32;
                stroke_rect(&mut img, m, m, w as i32 - 2 * m, h as i32 - 2 * m, 3, accent, 0.90);
                stroke_rect(&mut img, m + 12, m + 12, w as i32 - 2 * (m + 12), h as i32 - 2 * (m + 12), 2, accent, 0.65);
                // Radiating geometric fan chevrons.
                for i in -4..=4 {
                    let ang = -std::f32::consts::FRAC_PI_2 + i as f32 * 0.22;
                    let tx = cx + ang.cos() * min_d * 0.36;
                    let ty = hf * 0.72 + ang.sin() * min_d * 0.36;
                    draw_line(&mut img, cx, hf * 0.72, tx, ty, 2.0, accent, 0.55);
                }
                draw_diamond(&mut img, cx, cy, min_d * 0.16, min_d * 0.22, accent, 0.90, false);
                draw_diamond(&mut img, cx, cy, min_d * 0.10, min_d * 0.14, accent, 0.45, true);
            }
        }

        if req.config.overlay_typography {
            let bg_lum = luminance(primary);
            let ink = if bg_lum < 140.0 {
                paper
            } else {
                [24, 22, 20]
            };
            let shadow = if bg_lum < 140.0 {
                [8, 10, 14]
            } else {
                [245, 240, 230]
            };
            render_typography_overlay(&mut img, req, ink, accent, shadow);
        }

        encode_jpeg(&img, 90)
    }

    fn xml_escape(input: &str) -> String {
        input
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;")
    }

    /// Deterministically renders a clean, sanitized SVG editorial book cover matching `req`.
    pub fn render_procedural_cover_svg(req: &CoverGenRequest, seed: u64) -> String {
        let w = req.config.width.clamp(64, 4096);
        let h = req.config.height.clamp(64, 4096);
        let palette = resolve_palette(&req.brief, req.style, seed);
        let [primary, secondary, paper, accent] = palette;
        let c1 = rgb_to_hex(primary);
        let c2 = rgb_to_hex(secondary);
        let c_paper = rgb_to_hex(paper);
        let c_accent = rgb_to_hex(accent);
        let ink = if luminance(primary) < 140.0 {
            &c_paper
        } else {
            "#181614"
        };
        let cx = w as f32 * 0.5;
        let cy = h as f32 * 0.54;
        let min_d = (w.min(h)) as f32;

        let motif = match req.style {
            CoverStylePreset::ClassicEditorial => {
                let m = (min_d * 0.055) as u32;
                let m2 = m + 10;
                format!(
                    "<rect x=\"{m}\" y=\"{m}\" width=\"{rw}\" height=\"{rh}\" fill=\"none\" stroke=\"{c_accent}\" stroke-width=\"3\"/>\
<rect x=\"{m2}\" y=\"{m2}\" width=\"{rw2}\" height=\"{rh2}\" fill=\"none\" stroke=\"{c_paper}\" stroke-opacity=\"0.45\" stroke-width=\"1\"/>\
<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r:.1}\" fill=\"none\" stroke=\"{c_accent}\" stroke-width=\"2.5\"/>\
<polygon points=\"{cx:.1},{top:.1} {right:.1},{cy:.1} {cx:.1},{bot:.1} {left:.1},{cy:.1}\" fill=\"{c_accent}\" fill-opacity=\"0.2\" stroke=\"{c_accent}\" stroke-width=\"2\"/>",
                    rw = w.saturating_sub(2 * m),
                    rh = h.saturating_sub(2 * m),
                    rw2 = w.saturating_sub(2 * m2),
                    rh2 = h.saturating_sub(2 * m2),
                    r = min_d * 0.20,
                    top = cy - min_d * 0.14,
                    bot = cy + min_d * 0.14,
                    left = cx - min_d * 0.11,
                    right = cx + min_d * 0.11,
                )
            }
            CoverStylePreset::MinimalistSwiss => format!(
                "<rect x=\"0\" y=\"{by}\" width=\"{w}\" height=\"{bh}\" fill=\"{c2}\"/>\
<circle cx=\"{cxa:.1}\" cy=\"{cya:.1}\" r=\"{ra:.1}\" fill=\"{c_accent}\"/>\
<circle cx=\"{cxb:.1}\" cy=\"{cyb:.1}\" r=\"{rb:.1}\" fill=\"{c_paper}\" fill-opacity=\"0.92\"/>",
                by = (h as f32 * 0.42) as i32,
                bh = (h as f32 * 0.40) as i32,
                cxa = w as f32 * 0.36,
                cya = h as f32 * 0.56,
                ra = min_d * 0.22,
                cxb = w as f32 * 0.64,
                cyb = h as f32 * 0.60,
                rb = min_d * 0.16,
            ),
            CoverStylePreset::ArtDeco => {
                let m = (min_d * 0.045) as u32;
                format!(
                    "<rect x=\"{m}\" y=\"{m}\" width=\"{rw}\" height=\"{rh}\" fill=\"none\" stroke=\"{c_accent}\" stroke-width=\"3\"/>\
<polygon points=\"{cx:.1},{top:.1} {right:.1},{cy:.1} {cx:.1},{bot:.1} {left:.1},{cy:.1}\" fill=\"{c_accent}\" fill-opacity=\"0.25\" stroke=\"{c_accent}\" stroke-width=\"2.5\"/>",
                    rw = w.saturating_sub(2 * m),
                    rh = h.saturating_sub(2 * m),
                    top = cy - min_d * 0.22,
                    bot = cy + min_d * 0.22,
                    left = cx - min_d * 0.16,
                    right = cx + min_d * 0.16,
                )
            }
            CoverStylePreset::EpicFantasySciFi => format!(
                "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r1:.1}\" fill=\"none\" stroke=\"{c_accent}\" stroke-opacity=\"0.55\" stroke-width=\"1.5\"/>\
<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r2:.1}\" fill=\"none\" stroke=\"{c_accent}\" stroke-width=\"2.5\"/>\
<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r3:.1}\" fill=\"{c2}\"/>",
                r1 = min_d * 0.28,
                r2 = min_d * 0.21,
                r3 = min_d * 0.12,
            ),
            CoverStylePreset::VintageWoodcut | CoverStylePreset::PaintedIllustration => format!(
                "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r1:.1}\" fill=\"{c_paper}\" fill-opacity=\"0.22\"/>\
<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r2:.1}\" fill=\"{c_paper}\" fill-opacity=\"0.82\" stroke=\"{c_accent}\" stroke-width=\"2\"/>",
                r1 = min_d * 0.26,
                r2 = min_d * 0.12,
            ),
        };

        let title_esc = xml_escape(req.title.trim());
        let author_esc = xml_escape(req.author.trim());
        let series_svg = req
            .series
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                format!(
                    "<text x=\"{cx:.1}\" y=\"{sy:.1}\" text-anchor=\"middle\" fill=\"{c_accent}\" font-family=\"Georgia, serif\" font-size=\"{fs}\" letter-spacing=\"3\">{}</text>",
                    xml_escape(&s.to_ascii_uppercase()),
                    sy = h as f32 * 0.10,
                    fs = (min_d * 0.028).round() as u32,
                )
            })
            .unwrap_or_default();

        let typography = if req.config.overlay_typography {
            format!(
                "{series_svg}\
<text x=\"{cx:.1}\" y=\"{ty:.1}\" text-anchor=\"middle\" fill=\"{ink}\" font-family=\"Georgia, serif\" font-size=\"{tfs}\" font-weight=\"bold\">{title_esc}</text>\
<line x1=\"{lx1:.1}\" y1=\"{ly:.1}\" x2=\"{lx2:.1}\" y2=\"{ly:.1}\" stroke=\"{c_accent}\" stroke-width=\"2\"/>\
<text x=\"{cx:.1}\" y=\"{ay:.1}\" text-anchor=\"middle\" fill=\"{ink}\" font-family=\"Georgia, serif\" font-size=\"{afs}\" letter-spacing=\"2\">{author_esc}</text>",
                ty = h as f32 * 0.20,
                tfs = (min_d * 0.072).round() as u32,
                lx1 = w as f32 * 0.36,
                lx2 = w as f32 * 0.64,
                ly = h as f32 * 0.24,
                ay = h as f32 * 0.87,
                afs = (min_d * 0.036).round() as u32,
            )
        } else {
            String::new()
        };

        let raw_svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {w} {h}\" width=\"{w}\" height=\"{h}\">\
<defs><linearGradient id=\"bg\" x1=\"0\" y1=\"0\" x2=\"0\" y2=\"1\">\
<stop offset=\"0%\" stop-color=\"{c1}\"/><stop offset=\"100%\" stop-color=\"{c2}\"/>\
</linearGradient></defs>\
<rect width=\"{w}\" height=\"{h}\" fill=\"url(#bg)\"/>\
{motif}{typography}</svg>"
        );
        sanitize_svg(&raw_svg)
    }

    /// Decodes raw PNG/JPEG bytes, center-crops/resizes to `width x height`, optionally overlays
    /// crisp title/author typography, and re-encodes as JPEG.
    pub fn decode_and_normalize_cover_jpeg(
        raw_bytes: &[u8],
        req: &CoverGenRequest,
        seed: u64,
    ) -> Result<Vec<u8>, StudioError> {
        let width = req.config.width.clamp(64, 4096);
        let height = req.config.height.clamp(64, 4096);
        let decoded = image::load_from_memory(raw_bytes)
            .map_err(|e| StudioError::Synthesis(format!("failed to decode generated cover: {e}")))?;
        let mut rgb = decoded
            .resize_to_fill(width, height, FilterType::Lanczos3)
            .to_rgb8();

        if req.config.overlay_typography {
            let palette = resolve_palette(&req.brief, req.style, seed);
            let accent = palette[3];
            // Subtle darkened top/bottom bands so overlaid title & author stay legible.
            let top_band = (height as f32 * 0.30) as u32;
            for y in 0..top_band {
                let alpha = (1.0 - y as f32 / top_band as f32) * 0.55;
                for x in 0..width {
                    blend_pixel(&mut rgb, x as i32, y as i32, [10, 12, 18], alpha);
                }
            }
            let bot_start = (height as f32 * 0.76) as u32;
            let bot_span = (height - bot_start).max(1) as f32;
            for y in bot_start..height {
                let alpha = ((y - bot_start) as f32 / bot_span) * 0.60;
                for x in 0..width {
                    blend_pixel(&mut rgb, x as i32, y as i32, [10, 12, 18], alpha);
                }
            }
            render_typography_overlay(&mut rgb, req, [245, 240, 232], accent, [8, 10, 14]);
        }

        encode_jpeg(&rgb, 90)
    }

    /// Mockable orchestrator trait for generating book cover candidates.
    #[async_trait]
    pub trait CoverGenerator: Send + Sync {
        async fn generate_covers(
            &self,
            req: &CoverGenRequest,
        ) -> Result<Vec<GeneratedCoverCandidate>, StudioError>;
    }

    /// Multi-backend AI Cover Studio orchestrating `LocalDiffusion`, `LlmSvg`, `Procedural`,
    /// and the `Auto` fallback chain (`LocalDiffusion` -> `LlmSvg` -> `Procedural`).
    pub struct AiCoverStudio {
        diffusion: Option<Arc<dyn DiffusionTransport>>,
        svg_backend: Option<Arc<dyn SvgCoverBackend>>,
    }

    impl AiCoverStudio {
        pub fn new(
            diffusion: Option<Arc<dyn DiffusionTransport>>,
            svg_backend: Option<Arc<dyn SvgCoverBackend>>,
        ) -> Self {
            Self {
                diffusion,
                svg_backend,
            }
        }

        pub fn procedural_only() -> Self {
            Self::new(None, None)
        }

        pub fn default_with_ollama(client: OllamaClient) -> Result<Self, StudioError> {
            let diffusion = Arc::new(HttpDiffusionTransport::default_client()?);
            let svg = Arc::new(OllamaSvgCoverBackend::new(client));
            Ok(Self::new(Some(diffusion), Some(svg)))
        }

        pub fn with_diffusion(mut self, transport: Arc<dyn DiffusionTransport>) -> Self {
            self.diffusion = Some(transport);
            self
        }

        pub fn with_svg_backend(mut self, backend: Arc<dyn SvgCoverBackend>) -> Self {
            self.svg_backend = Some(backend);
            self
        }

        async fn try_diffusion(
            &self,
            req: &CoverGenRequest,
            prompt: &str,
            idx: u8,
            seed: u64,
        ) -> Result<GeneratedCoverCandidate, StudioError> {
            let transport = self.diffusion.as_ref().ok_or_else(|| {
                StudioError::Synthesis("no local diffusion transport configured".to_string())
            })?;
            let endpoint = req
                .config
                .endpoint_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    StudioError::Synthesis("diffusion endpoint_url is not configured".to_string())
                })?;
            let w = req.config.width.clamp(64, 4096);
            let h = req.config.height.clamp(64, 4096);
            let raw = transport
                .generate(
                    endpoint,
                    req.config.model_id.as_deref(),
                    prompt,
                    &req.brief.negative_prompt,
                    w,
                    h,
                    req.config.steps.clamp(1, 150),
                    seed,
                )
                .await?;
            let jpeg = decode_and_normalize_cover_jpeg(&raw, req, seed)?;
            let palette_names: Vec<String> = resolve_palette(&req.brief, req.style, seed)
                .into_iter()
                .map(describe_rgb_color)
                .collect();
            let alt_text =
                format_cover_alt_text(req, CoverGenBackendChoice::LocalDiffusion, &palette_names);
            Ok(GeneratedCoverCandidate {
                candidate_id: format!("diff-{seed}-{idx}"),
                backend_used: CoverGenBackendChoice::LocalDiffusion,
                style: req.style,
                prompt_used: prompt.to_string(),
                mime_type: "image/jpeg".to_string(),
                width: w,
                height: h,
                svg_source: None,
                image_bytes_base64: Some(BASE64_STD.encode(jpeg)),
                alt_text,
            })
        }

        async fn try_llm_svg(
            &self,
            req: &CoverGenRequest,
            prompt: &str,
            idx: u8,
            seed: u64,
        ) -> Result<GeneratedCoverCandidate, StudioError> {
            let backend = self.svg_backend.as_ref().ok_or_else(|| {
                StudioError::Synthesis("no LLM SVG cover backend configured".to_string())
            })?;
            let raw_svg = backend.generate_svg(req, prompt, idx, seed).await?;
            let clean_svg = sanitize_svg(&raw_svg);
            if !clean_svg.to_ascii_lowercase().contains("<svg") {
                return Err(StudioError::Synthesis(
                    "LLM SVG output contained no <svg> root after sanitization".to_string(),
                ));
            }
            let w = req.config.width.clamp(64, 4096);
            let h = req.config.height.clamp(64, 4096);
            let jpeg = render_procedural_cover_jpeg(req, seed)?;
            let palette_names: Vec<String> = resolve_palette(&req.brief, req.style, seed)
                .into_iter()
                .map(describe_rgb_color)
                .collect();
            let alt_text =
                format_cover_alt_text(req, CoverGenBackendChoice::LlmSvg, &palette_names);
            Ok(GeneratedCoverCandidate {
                candidate_id: format!("svg-{seed}-{idx}"),
                backend_used: CoverGenBackendChoice::LlmSvg,
                style: req.style,
                prompt_used: prompt.to_string(),
                mime_type: "image/jpeg".to_string(),
                width: w,
                height: h,
                svg_source: Some(clean_svg),
                image_bytes_base64: Some(BASE64_STD.encode(jpeg)),
                alt_text,
            })
        }

        fn make_procedural(
            &self,
            req: &CoverGenRequest,
            prompt: &str,
            idx: u8,
            seed: u64,
        ) -> Result<GeneratedCoverCandidate, StudioError> {
            let w = req.config.width.clamp(64, 4096);
            let h = req.config.height.clamp(64, 4096);
            let jpeg = render_procedural_cover_jpeg(req, seed)?;
            let svg = render_procedural_cover_svg(req, seed);
            let palette_names: Vec<String> = resolve_palette(&req.brief, req.style, seed)
                .into_iter()
                .map(describe_rgb_color)
                .collect();
            let alt_text =
                format_cover_alt_text(req, CoverGenBackendChoice::Procedural, &palette_names);
            Ok(GeneratedCoverCandidate {
                candidate_id: format!("proc-{seed}-{idx}"),
                backend_used: CoverGenBackendChoice::Procedural,
                style: req.style,
                prompt_used: prompt.to_string(),
                mime_type: "image/jpeg".to_string(),
                width: w,
                height: h,
                svg_source: Some(svg),
                image_bytes_base64: Some(BASE64_STD.encode(jpeg)),
                alt_text,
            })
        }
    }

    #[async_trait]
    impl CoverGenerator for AiCoverStudio {
        async fn generate_covers(
            &self,
            req: &CoverGenRequest,
        ) -> Result<Vec<GeneratedCoverCandidate>, StudioError> {
            let count = req.count.clamp(1, 4);
            let base_seed = req
                .seed
                .unwrap_or_else(|| fnv1a_seed(req.title.trim(), req.author.trim()));
            let prompt = build_cover_prompt(req);
            let mut results = Vec::with_capacity(count as usize);

            for idx in 0..count {
                let seed = base_seed.wrapping_add((idx as u64).wrapping_mul(1009));
                let candidate = match req.config.backend {
                    CoverGenBackendChoice::LocalDiffusion => {
                        self.try_diffusion(req, &prompt, idx, seed).await?
                    }
                    CoverGenBackendChoice::LlmSvg => {
                        self.try_llm_svg(req, &prompt, idx, seed).await?
                    }
                    CoverGenBackendChoice::Procedural => {
                        self.make_procedural(req, &prompt, idx, seed)?
                    }
                    CoverGenBackendChoice::Auto => {
                        if let Ok(c) = self.try_diffusion(req, &prompt, idx, seed).await {
                            c
                        } else if let Ok(c) = self.try_llm_svg(req, &prompt, idx, seed).await {
                            c
                        } else {
                            self.make_procedural(req, &prompt, idx, seed)?
                        }
                    }
                };
                results.push(candidate);
            }

            Ok(results)
        }
    }
}

#[cfg(feature = "native")]
pub use native::{
    AiCoverStudio, CoverGenerator, DiffusionTransport, HttpDiffusionTransport,
    OllamaSvgCoverBackend, SvgCoverBackend, decode_and_normalize_cover_jpeg,
    extract_svg_fragment, render_procedural_cover_jpeg, render_procedural_cover_svg, sanitize_svg,
};
