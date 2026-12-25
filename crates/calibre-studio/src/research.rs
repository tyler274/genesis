//! Book metadata gap detection, external bibliographic lookup, and local LLM book research.
//!
//! All DTOs and [`detect_metadata_gaps`] are unconditionally compiled and 100% WASM-safe
//! (`--no-default-features`). Under the `native` feature, [`OllamaBookResearcher`] and
//! [`OpenLibraryLookup`] provide structured JSON-schema research grounded in book snapshots,
//! optional chapter excerpts, and external bibliographic facts.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Snapshot of a book's current metadata used for gap detection and research grounding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct BookMetadataSnapshot {
    pub id: i64,
    pub title: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub series: Option<String>,
    #[serde(default)]
    pub series_index: Option<f32>,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub pub_year: Option<i32>,
    #[serde(default)]
    pub isbn: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub synopsis: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub has_cover: bool,
    #[serde(default)]
    pub excerpt: Option<String>,
}

/// Categories of missing or thin metadata discovered on a [`BookMetadataSnapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetadataGapKind {
    MissingSynopsis,
    MissingTags,
    MissingSeries,
    MissingPublisherOrYear,
    MissingIsbn,
    MissingCover,
    MissingLiteraryContext,
}

impl MetadataGapKind {
    /// Human-readable label suitable for UI checklists and gap summaries.
    pub const fn label(self) -> &'static str {
        match self {
            Self::MissingSynopsis => "synopsis",
            Self::MissingTags => "tags",
            Self::MissingSeries => "series",
            Self::MissingPublisherOrYear => "publisher/year",
            Self::MissingIsbn => "ISBN",
            Self::MissingCover => "cover",
            Self::MissingLiteraryContext => "literary context",
        }
    }
}

/// Report describing missing metadata fields and an overall completeness score (`0.0..=1.0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetadataGapReport {
    pub book_id: i64,
    pub gaps: Vec<MetadataGapKind>,
    pub completeness_score: f32,
    pub summary: String,
}

/// Spoiler-free character note produced by book research.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ResearchedCharacter {
    pub name: String,
    pub role: String,
    pub brief_description: String,
}

/// Comparable or read-alike book recommendation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RelatedBookSuggestion {
    pub title: String,
    pub author: String,
    pub reason: String,
}

/// Structured art direction brief used to drive AI cover generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverArtBrief {
    pub visual_prompt: String,
    #[serde(default)]
    pub negative_prompt: String,
    pub art_style: String,
    #[serde(default)]
    pub palette_hex: Vec<String>,
    pub composition: String,
    pub focal_motif: String,
    pub typography_style: String,
}

impl Default for CoverArtBrief {
    fn default() -> Self {
        Self {
            visual_prompt: "Atmospheric editorial book cover illustration with balanced lighting"
                .to_string(),
            negative_prompt: "blurry, watermark, signature, low contrast, garbled text".to_string(),
            art_style: "editorial illustration".to_string(),
            palette_hex: vec![
                "#1B263B".to_string(),
                "#415A77".to_string(),
                "#E0E1DD".to_string(),
                "#C9A227".to_string(),
            ],
            composition: "centered vertical symmetry with generous top and bottom title margins"
                .to_string(),
            focal_motif: "symbolic geometric emblem".to_string(),
            typography_style: "refined serif display capitals with subtle tracking".to_string(),
        }
    }
}

/// Tracks where a researched metadata field originated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldProvenance {
    pub source: String,
    #[serde(default)]
    pub note: Option<String>,
}

/// Structured output returned by local LLM book research.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BookResearchResult {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub series: Option<String>,
    #[serde(default)]
    pub series_index: Option<f32>,
    #[serde(default)]
    pub pub_year: Option<i32>,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub isbn_candidates: Vec<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub synopsis: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub themes: Vec<String>,
    #[serde(default)]
    pub key_characters: Vec<ResearchedCharacter>,
    #[serde(default)]
    pub literary_context: Option<String>,
    #[serde(default)]
    pub related_books: Vec<RelatedBookSuggestion>,
    #[serde(default)]
    pub cover_art_brief: CoverArtBrief,
    #[serde(default)]
    pub confidence: BTreeMap<String, f32>,
    #[serde(default)]
    pub provenance: BTreeMap<String, FieldProvenance>,
    pub model_used: String,
}

/// Per-field opt-in selection controlling which researched fields are written back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResearchApplySelection {
    #[serde(default)]
    pub title: bool,
    #[serde(default)]
    pub authors: bool,
    #[serde(default)]
    pub series: bool,
    #[serde(default)]
    pub publisher: bool,
    #[serde(default)]
    pub pub_year: bool,
    #[serde(default)]
    pub isbn: bool,
    #[serde(default)]
    pub language: bool,
    #[serde(default)]
    pub synopsis: bool,
    #[serde(default)]
    pub tags: bool,
    #[serde(default)]
    pub overwrite_existing: bool,
    #[serde(default)]
    pub polish_epub: bool,
}

impl Default for ResearchApplySelection {
    fn default() -> Self {
        Self {
            title: false,
            authors: false,
            series: true,
            publisher: true,
            pub_year: true,
            isbn: true,
            language: true,
            synopsis: true,
            tags: true,
            overwrite_existing: false,
            polish_epub: false,
        }
    }
}

impl ResearchApplySelection {
    /// Selects all bibliographic/enrichment fields to fill missing gaps without overwriting.
    pub const fn fill_missing_only() -> Self {
        Self {
            title: true,
            authors: true,
            series: true,
            publisher: true,
            pub_year: true,
            isbn: true,
            language: true,
            synopsis: true,
            tags: true,
            overwrite_existing: false,
            polish_epub: false,
        }
    }

    /// Builds a selection targeting the gaps reported by [`detect_metadata_gaps`].
    pub fn for_gaps(report: &MetadataGapReport) -> Self {
        let mut sel = Self {
            title: false,
            authors: false,
            series: false,
            publisher: false,
            pub_year: false,
            isbn: false,
            language: false,
            synopsis: false,
            tags: false,
            overwrite_existing: false,
            polish_epub: false,
        };
        for gap in &report.gaps {
            match gap {
                MetadataGapKind::MissingSynopsis => sel.synopsis = true,
                MetadataGapKind::MissingTags => sel.tags = true,
                MetadataGapKind::MissingSeries => sel.series = true,
                MetadataGapKind::MissingPublisherOrYear => {
                    sel.publisher = true;
                    sel.pub_year = true;
                }
                MetadataGapKind::MissingIsbn => sel.isbn = true,
                MetadataGapKind::MissingLiteraryContext => {
                    sel.synopsis = true;
                    sel.tags = true;
                }
                MetadataGapKind::MissingCover => {}
            }
        }
        sel
    }
}

fn is_blank(opt: &Option<String>) -> bool {
    opt.as_deref().map(str::trim).is_none_or(str::is_empty)
}

/// Inspects a [`BookMetadataSnapshot`] and reports missing or thin metadata fields.
///
/// Thresholds:
/// - [`MetadataGapKind::MissingSynopsis`]: absent or shorter than 20 trimmed characters.
/// - [`MetadataGapKind::MissingTags`]: no non-empty tags.
/// - [`MetadataGapKind::MissingSeries`]: absent or blank series name.
/// - [`MetadataGapKind::MissingPublisherOrYear`]: absent/blank publisher OR absent pub_year.
/// - [`MetadataGapKind::MissingIsbn`]: absent or blank ISBN.
/// - [`MetadataGapKind::MissingCover`]: `has_cover == false`.
/// - [`MetadataGapKind::MissingLiteraryContext`]: synopsis shorter than 60 chars OR fewer than 2 non-empty tags.
pub fn detect_metadata_gaps(snapshot: &BookMetadataSnapshot) -> MetadataGapReport {
    let mut gaps = Vec::new();
    let mut missing_weight: f32 = 0.0;

    let synopsis_len = snapshot
        .synopsis
        .as_deref()
        .map(|s| s.trim().chars().count())
        .unwrap_or(0);
    let non_empty_tags = snapshot.tags.iter().filter(|t| !t.trim().is_empty()).count();

    if synopsis_len < 20 {
        gaps.push(MetadataGapKind::MissingSynopsis);
        missing_weight += 0.25;
    }
    if non_empty_tags == 0 {
        gaps.push(MetadataGapKind::MissingTags);
        missing_weight += 0.15;
    }
    if is_blank(&snapshot.series) {
        gaps.push(MetadataGapKind::MissingSeries);
        missing_weight += 0.05;
    }
    if is_blank(&snapshot.publisher) || snapshot.pub_year.is_none() {
        gaps.push(MetadataGapKind::MissingPublisherOrYear);
        missing_weight += 0.15;
    }
    if is_blank(&snapshot.isbn) {
        gaps.push(MetadataGapKind::MissingIsbn);
        missing_weight += 0.10;
    }
    if !snapshot.has_cover {
        gaps.push(MetadataGapKind::MissingCover);
        missing_weight += 0.20;
    }
    if synopsis_len < 60 || non_empty_tags < 2 {
        gaps.push(MetadataGapKind::MissingLiteraryContext);
        missing_weight += 0.10;
    }

    let completeness_score = if gaps.is_empty() {
        1.0
    } else {
        (1.0 - missing_weight).clamp(0.0, 1.0)
    };

    let summary = if gaps.is_empty() {
        format!("Metadata for '{}' is complete.", snapshot.title.trim())
    } else {
        let labels: Vec<&str> = gaps.iter().map(|g| g.label()).collect();
        format!(
            "Missing {} metadata field(s) for '{}': {}.",
            gaps.len(),
            snapshot.title.trim(),
            labels.join(", ")
        )
    };

    MetadataGapReport {
        book_id: snapshot.id,
        gaps,
        completeness_score,
        summary,
    }
}

/// Validates and normalizes a hex RGB color string to uppercase `#RRGGBB`.
pub fn sanitize_hex_color(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 => {
            let mut out = String::with_capacity(7);
            out.push('#');
            for ch in hex.chars() {
                let up = ch.to_ascii_uppercase();
                out.push(up);
                out.push(up);
            }
            Some(out)
        }
        6 => Some(format!("#{}", hex.to_ascii_uppercase())),
        _ => None,
    }
}

/// Sanitizes, deduplicates, and caps a color palette to at most 8 uppercase `#RRGGBB` values.
pub fn sanitize_palette(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in raw {
        if let Some(norm) = sanitize_hex_color(entry)
            && !out.contains(&norm)
        {
            out.push(norm);
            if out.len() >= 8 {
                break;
            }
        }
    }
    out
}

#[cfg(feature = "native")]
mod native {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};
    use voicebox_core::async_trait;

    use super::{
        BookMetadataSnapshot, BookResearchResult, CoverArtBrief, FieldProvenance,
        MetadataGapReport, RelatedBookSuggestion, ResearchedCharacter, detect_metadata_gaps,
        is_blank, sanitize_palette,
    };
    use crate::dto::QWEN4_UNCENSORED_OLLAMA_TAG;
    use crate::ollama::{ChatMessage, DirectorBackend, OllamaClient, adaptive_num_ctx};
    use crate::session::StudioError;
    use crate::vram::VramResidencyPolicy;

    /// Default Open Library endpoint used by [`OpenLibraryLookup`].
    pub const DEFAULT_OPEN_LIBRARY_URL: &str = "https://openlibrary.org";

    /// Default max generation tokens for structured book research responses.
    pub const DEFAULT_RESEARCH_NUM_PREDICT: u32 = 2048;

    /// Maximum chapter excerpt characters included in the research prompt.
    pub const MAX_EXCERPT_CHARS: usize = 6_000;

    /// Normalized external bibliographic facts fetched from Open Library or another catalog.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
    pub struct ExternalBookFacts {
        pub source: String,
        #[serde(default)]
        pub title: Option<String>,
        #[serde(default)]
        pub authors: Vec<String>,
        #[serde(default)]
        pub publisher: Option<String>,
        #[serde(default)]
        pub pub_year: Option<i32>,
        #[serde(default)]
        pub isbn: Option<String>,
        #[serde(default)]
        pub subjects: Vec<String>,
        #[serde(default)]
        pub description: Option<String>,
        #[serde(default)]
        pub series: Option<String>,
        #[serde(default)]
        pub language: Option<String>,
        #[serde(default)]
        pub source_url: Option<String>,
    }

    /// Mockable external bibliographic lookup source (e.g. Open Library).
    #[async_trait]
    pub trait MetadataLookupSource: Send + Sync {
        async fn lookup(
            &self,
            snapshot: &BookMetadataSnapshot,
        ) -> Result<Option<ExternalBookFacts>, StudioError>;
    }

    /// Real HTTP Open Library lookup adapter that degrades gracefully when offline.
    #[derive(Debug, Clone)]
    pub struct OpenLibraryLookup {
        http: reqwest::Client,
        base_url: String,
    }

    impl OpenLibraryLookup {
        pub fn new(base_url: impl Into<String>, timeout: Duration) -> Result<Self, StudioError> {
            let http = reqwest::Client::builder()
                .timeout(timeout)
                .build()
                .map_err(|e| {
                    StudioError::Direction(format!("failed to build OpenLibrary client: {e}"))
                })?;
            Ok(Self {
                http,
                base_url: base_url.into().trim_end_matches('/').to_string(),
            })
        }

        pub fn default_client() -> Result<Self, StudioError> {
            Self::new(DEFAULT_OPEN_LIBRARY_URL, Duration::from_secs(6))
        }

        pub fn base_url(&self) -> &str {
            &self.base_url
        }
    }

    fn url_encode_component(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        for byte in input.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(byte as char);
                }
                b' ' => out.push('+'),
                _ => {
                    out.push('%');
                    const HEX: &[u8; 16] = b"0123456789ABCDEF";
                    out.push(HEX[(byte >> 4) as usize] as char);
                    out.push(HEX[(byte & 0x0F) as usize] as char);
                }
            }
        }
        out
    }

    fn extract_year(raw: &str) -> Option<i32> {
        let mut digits = String::new();
        for ch in raw.chars() {
            if ch.is_ascii_digit() {
                digits.push(ch);
                if digits.len() == 4 {
                    if let Ok(year) = digits.parse::<i32>()
                        && (1000..=2100).contains(&year)
                    {
                        return Some(year);
                    }
                    digits.remove(0);
                }
            } else {
                digits.clear();
            }
        }
        None
    }

    fn parse_open_library_isbn_payload(isbn: &str, body: &Value) -> Option<ExternalBookFacts> {
        let key = format!("ISBN:{isbn}");
        let entry = body.get(&key).or_else(|| body.as_object()?.values().next())?;
        let title = entry
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_string);
        let authors = entry
            .get("authors")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|a| a.get("name").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let publisher = entry
            .get("publishers")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|p| p.get("name").and_then(Value::as_str))
            .map(str::to_string);
        let pub_year = entry
            .get("publish_date")
            .and_then(Value::as_str)
            .and_then(extract_year);
        let subjects = entry
            .get("subjects")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|s| s.get("name").and_then(Value::as_str).map(str::to_string))
                    .take(12)
                    .collect()
            })
            .unwrap_or_default();
        let description = entry
            .get("excerpts")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|e| e.get("text").and_then(Value::as_str))
            .map(str::to_string);
        let source_url = entry
            .get("url")
            .and_then(Value::as_str)
            .map(str::to_string);
        Some(ExternalBookFacts {
            source: "open_library".to_string(),
            title,
            authors,
            publisher,
            pub_year,
            isbn: Some(isbn.to_string()),
            subjects,
            description,
            series: None,
            language: None,
            source_url,
        })
    }

    fn parse_open_library_search_payload(body: &Value) -> Option<ExternalBookFacts> {
        let doc = body.get("docs")?.as_array()?.first()?;
        let title = doc.get("title").and_then(Value::as_str).map(str::to_string);
        let authors = doc
            .get("author_name")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let publisher = doc
            .get("publisher")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .map(str::to_string);
        let pub_year = doc
            .get("first_publish_year")
            .and_then(Value::as_i64)
            .and_then(|y| i32::try_from(y).ok());
        let isbn = doc
            .get("isbn")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .map(str::to_string);
        let subjects = doc
            .get("subject")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .take(12)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let language = doc
            .get("language")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .map(str::to_string);
        let source_url = doc
            .get("key")
            .and_then(Value::as_str)
            .map(|k| format!("https://openlibrary.org{k}"));
        Some(ExternalBookFacts {
            source: "open_library".to_string(),
            title,
            authors,
            publisher,
            pub_year,
            isbn,
            subjects,
            description: None,
            series: None,
            language,
            source_url,
        })
    }

    #[async_trait]
    impl MetadataLookupSource for OpenLibraryLookup {
        async fn lookup(
            &self,
            snapshot: &BookMetadataSnapshot,
        ) -> Result<Option<ExternalBookFacts>, StudioError> {
            let clean_isbn = snapshot
                .isbn
                .as_deref()
                .map(|s| {
                    s.chars()
                        .filter(|c| c.is_ascii_alphanumeric())
                        .collect::<String>()
                })
                .filter(|s| !s.is_empty());

            let (url, is_isbn_query) = if let Some(ref isbn) = clean_isbn {
                (
                    format!(
                        "{}/api/books?bibkeys=ISBN:{}&format=json&jscmd=data",
                        self.base_url,
                        url_encode_component(isbn)
                    ),
                    true,
                )
            } else {
                let title = snapshot.title.trim();
                if title.is_empty() {
                    return Ok(None);
                }
                let mut url = format!(
                    "{}/search.json?title={}&limit=1",
                    self.base_url,
                    url_encode_component(title)
                );
                if let Some(first_author) =
                    snapshot.authors.iter().map(|a| a.trim()).find(|a| !a.is_empty())
                {
                    url.push_str("&author=");
                    url.push_str(&url_encode_component(first_author));
                }
                (url, false)
            };

            // Gracefully skip offline/TLS/network errors rather than aborting local research.
            let resp = match self.http.get(&url).send().await {
                Ok(r) if r.status().is_success() => r,
                _ => return Ok(None),
            };
            let body: Value = match resp.json().await {
                Ok(v) => v,
                Err(_) => return Ok(None),
            };

            if is_isbn_query {
                let isbn = clean_isbn.unwrap_or_default();
                Ok(parse_open_library_isbn_payload(&isbn, &body))
            } else {
                Ok(parse_open_library_search_payload(&body))
            }
        }
    }

    /// Strict JSON Schema sent to Ollama `/api/chat` `format` for structured book research.
    pub fn research_json_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "title": { "type": ["string", "null"] },
                "authors": { "type": "array", "items": { "type": "string" } },
                "series": { "type": ["string", "null"] },
                "series_index": { "type": ["number", "null"] },
                "pub_year": { "type": ["integer", "null"] },
                "publisher": { "type": ["string", "null"] },
                "isbn_candidates": { "type": "array", "items": { "type": "string" } },
                "language": { "type": ["string", "null"] },
                "synopsis": { "type": ["string", "null"] },
                "tags": { "type": "array", "items": { "type": "string" } },
                "genres": { "type": "array", "items": { "type": "string" } },
                "themes": { "type": "array", "items": { "type": "string" } },
                "key_characters": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string" },
                            "role": { "type": "string" },
                            "brief_description": { "type": "string" }
                        },
                        "required": ["name", "role", "brief_description"],
                        "additionalProperties": false
                    }
                },
                "literary_context": { "type": ["string", "null"] },
                "related_books": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string" },
                            "author": { "type": "string" },
                            "reason": { "type": "string" }
                        },
                        "required": ["title", "author", "reason"],
                        "additionalProperties": false
                    }
                },
                "cover_art_brief": {
                    "type": "object",
                    "properties": {
                        "visual_prompt": { "type": "string" },
                        "negative_prompt": { "type": "string" },
                        "art_style": { "type": "string" },
                        "palette_hex": { "type": "array", "items": { "type": "string" } },
                        "composition": { "type": "string" },
                        "focal_motif": { "type": "string" },
                        "typography_style": { "type": "string" }
                    },
                    "required": [
                        "visual_prompt",
                        "negative_prompt",
                        "art_style",
                        "palette_hex",
                        "composition",
                        "focal_motif",
                        "typography_style"
                    ],
                    "additionalProperties": false
                },
                "confidence": {
                    "type": "object",
                    "additionalProperties": { "type": "number" }
                }
            },
            "required": [
                "title",
                "authors",
                "series",
                "series_index",
                "pub_year",
                "publisher",
                "isbn_candidates",
                "language",
                "synopsis",
                "tags",
                "genres",
                "themes",
                "key_characters",
                "literary_context",
                "related_books",
                "cover_art_brief",
                "confidence"
            ],
            "additionalProperties": false
        })
    }

    /// Builds the system + user messages grounding the LLM on snapshot, gaps, excerpt, and facts.
    pub fn build_metadata_research_prompt(
        snapshot: &BookMetadataSnapshot,
        gaps: &MetadataGapReport,
        external_facts: Option<&ExternalBookFacts>,
    ) -> Vec<ChatMessage> {
        let system = "You are a careful literary bibliographer and book-cover art director. \
Return ONLY valid JSON matching the provided schema. \
STRICT RULE: keep synopsis, literary_context, and key_characters completely SPOILER-FREE \
(never reveal twists, endings, deaths, or late-book revelations). \
Ground bibliographic facts in the provided book snapshot, chapter excerpt, and external catalog \
facts when present. Do not invent ISBNs; return an empty isbn_candidates list when uncertain. \
Score each field's confidence strictly between 0.0 and 1.0. \
For cover_art_brief, write a vivid, print-ready, original editorial cover concept with a clean \
hex color palette (#RRGGBB), composition, focal motif, typography style, and negative prompt \
(never request text baked into the illustration, watermarks, or living artist imitation).";

        let mut user = String::new();
        user.push_str("## Book Snapshot\n");
        user.push_str(&format!("Title: {}\n", snapshot.title.trim()));
        if !snapshot.authors.is_empty() {
            user.push_str(&format!("Authors: {}\n", snapshot.authors.join(", ")));
        }
        if let Some(ref series) = snapshot.series {
            user.push_str(&format!(
                "Series: {series} (index: {:?})\n",
                snapshot.series_index
            ));
        }
        if let Some(ref publisher) = snapshot.publisher {
            user.push_str(&format!("Publisher: {publisher}\n"));
        }
        if let Some(year) = snapshot.pub_year {
            user.push_str(&format!("Publication Year: {year}\n"));
        }
        if let Some(ref isbn) = snapshot.isbn {
            user.push_str(&format!("ISBN: {isbn}\n"));
        }
        if let Some(ref lang) = snapshot.language {
            user.push_str(&format!("Language: {lang}\n"));
        }
        if let Some(ref syn) = snapshot.synopsis
            && !syn.trim().is_empty()
        {
            user.push_str(&format!("Existing Synopsis: {}\n", syn.trim()));
        }
        if !snapshot.tags.is_empty() {
            user.push_str(&format!("Existing Tags: {}\n", snapshot.tags.join(", ")));
        }
        user.push_str(&format!("Has Cover: {}\n", snapshot.has_cover));
        user.push_str(&format!("\n## Detected Metadata Gaps\n{}\n", gaps.summary));

        if let Some(facts) = external_facts {
            user.push_str(&format!("\n## External Catalog Facts ({})\n", facts.source));
            if let Some(ref t) = facts.title {
                user.push_str(&format!("Title: {t}\n"));
            }
            if !facts.authors.is_empty() {
                user.push_str(&format!("Authors: {}\n", facts.authors.join(", ")));
            }
            if let Some(ref p) = facts.publisher {
                user.push_str(&format!("Publisher: {p}\n"));
            }
            if let Some(y) = facts.pub_year {
                user.push_str(&format!("Publication Year: {y}\n"));
            }
            if let Some(ref i) = facts.isbn {
                user.push_str(&format!("ISBN: {i}\n"));
            }
            if let Some(ref s) = facts.series {
                user.push_str(&format!("Series: {s}\n"));
            }
            if let Some(ref l) = facts.language {
                user.push_str(&format!("Language: {l}\n"));
            }
            if !facts.subjects.is_empty() {
                user.push_str(&format!("Subjects: {}\n", facts.subjects.join(", ")));
            }
            if let Some(ref d) = facts.description {
                user.push_str(&format!("Catalog Description: {d}\n"));
            }
            if let Some(ref url) = facts.source_url {
                user.push_str(&format!("Source URL: {url}\n"));
            }
        }

        if let Some(ref excerpt) = snapshot.excerpt
            && !excerpt.trim().is_empty()
        {
            let truncated: String = excerpt.trim().chars().take(MAX_EXCERPT_CHARS).collect();
            user.push_str("\n## Opening Chapter Excerpt (Spoiler-Free Grounding)\n");
            user.push_str(&truncated);
            user.push('\n');
        }

        user.push_str(
            "\nProduce the complete spoiler-free research JSON and cover_art_brief now.",
        );

        vec![ChatMessage::system(system), ChatMessage::user(user)]
    }

    #[derive(Debug, Deserialize)]
    struct RawBookResearchPayload {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        authors: Vec<String>,
        #[serde(default)]
        series: Option<String>,
        #[serde(default)]
        series_index: Option<f32>,
        #[serde(default)]
        pub_year: Option<i32>,
        #[serde(default)]
        publisher: Option<String>,
        #[serde(default)]
        isbn_candidates: Vec<String>,
        #[serde(default)]
        language: Option<String>,
        #[serde(default)]
        synopsis: Option<String>,
        #[serde(default)]
        tags: Vec<String>,
        #[serde(default)]
        genres: Vec<String>,
        #[serde(default)]
        themes: Vec<String>,
        #[serde(default)]
        key_characters: Vec<ResearchedCharacter>,
        #[serde(default)]
        literary_context: Option<String>,
        #[serde(default)]
        related_books: Vec<RelatedBookSuggestion>,
        #[serde(default)]
        cover_art_brief: CoverArtBrief,
        #[serde(default)]
        confidence: BTreeMap<String, f32>,
    }

    fn strip_markdown_fences(raw: &str) -> &str {
        let trimmed = raw.trim();
        if let Some(after_open) = trimmed.strip_prefix("```") {
            let after_lang = after_open
                .strip_prefix("json")
                .or_else(|| after_open.strip_prefix("JSON"))
                .unwrap_or(after_open);
            let after_lang = after_lang.trim_start();
            if let Some(inner) = after_lang.strip_suffix("```") {
                return inner.trim();
            }
        }
        trimmed
    }

    fn normalize_opt_string(opt: Option<String>) -> Option<String> {
        opt.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }

    fn dedup_trimmed(items: Vec<String>) -> Vec<String> {
        let mut out = Vec::new();
        for item in items {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !out.iter().any(|existing: &String| existing.eq_ignore_ascii_case(trimmed)) {
                out.push(trimmed.to_string());
            }
        }
        out
    }

    /// Parses and validates an LLM JSON research payload, clamping confidences and sanitizing hex colors.
    pub fn parse_research_response(
        raw_json: &str,
        model_used: &str,
        snapshot: &BookMetadataSnapshot,
        external_facts: Option<&ExternalBookFacts>,
    ) -> Result<BookResearchResult, StudioError> {
        let cleaned = strip_markdown_fences(raw_json);
        let raw: RawBookResearchPayload = serde_json::from_str(cleaned).map_err(|e| {
            StudioError::Serialization(format!("invalid book research JSON payload: {e}"))
        })?;

        let mut confidence = BTreeMap::new();
        for (k, v) in raw.confidence {
            if v.is_finite() {
                confidence.insert(k, v.clamp(0.0, 1.0));
            }
        }

        let mut brief = raw.cover_art_brief;
        brief.palette_hex = sanitize_palette(&brief.palette_hex);
        if brief.palette_hex.is_empty() {
            brief.palette_hex = CoverArtBrief::default().palette_hex;
        }
        if brief.visual_prompt.trim().is_empty() {
            brief.visual_prompt = CoverArtBrief::default().visual_prompt;
        }
        if brief.art_style.trim().is_empty() {
            brief.art_style = CoverArtBrief::default().art_style;
        }
        if brief.composition.trim().is_empty() {
            brief.composition = CoverArtBrief::default().composition;
        }
        if brief.focal_motif.trim().is_empty() {
            brief.focal_motif = CoverArtBrief::default().focal_motif;
        }
        if brief.typography_style.trim().is_empty() {
            brief.typography_style = CoverArtBrief::default().typography_style;
        }

        let title = normalize_opt_string(raw.title);
        let authors = dedup_trimmed(raw.authors);
        let series = normalize_opt_string(raw.series);
        let publisher = normalize_opt_string(raw.publisher);
        let language = normalize_opt_string(raw.language);
        let synopsis = normalize_opt_string(raw.synopsis);
        let literary_context = normalize_opt_string(raw.literary_context);
        let isbn_candidates = dedup_trimmed(raw.isbn_candidates);
        let tags = dedup_trimmed(raw.tags);
        let genres = dedup_trimmed(raw.genres);
        let themes = dedup_trimmed(raw.themes);
        let pub_year = raw.pub_year.filter(|y| (1000..=2100).contains(y));
        let series_index = raw.series_index.filter(|i| i.is_finite() && *i >= 0.0);

        let mut provenance = BTreeMap::new();
        let llm_prov = |note: Option<String>| FieldProvenance {
            source: "llm_research".to_string(),
            note,
        };
        let ext_source = external_facts.map(|f| f.source.as_str());
        let ext_note = external_facts.and_then(|f| f.source_url.clone());

        let record_prov = |map: &mut BTreeMap<String, FieldProvenance>,
                           field: &str,
                           from_snapshot: bool,
                           from_external: bool| {
            let prov = if from_external {
                FieldProvenance {
                    source: ext_source.unwrap_or("external_lookup").to_string(),
                    note: ext_note.clone(),
                }
            } else if from_snapshot {
                FieldProvenance {
                    source: "existing_snapshot".to_string(),
                    note: None,
                }
            } else {
                llm_prov(Some(model_used.to_string()))
            };
            map.insert(field.to_string(), prov);
        };

        if title.is_some() {
            record_prov(
                &mut provenance,
                "title",
                !snapshot.title.trim().is_empty(),
                external_facts.is_some_and(|f| !is_blank(&f.title)),
            );
        }
        if !authors.is_empty() {
            record_prov(
                &mut provenance,
                "authors",
                !snapshot.authors.is_empty(),
                external_facts.is_some_and(|f| !f.authors.is_empty()),
            );
        }
        if series.is_some() {
            record_prov(
                &mut provenance,
                "series",
                !is_blank(&snapshot.series),
                external_facts.is_some_and(|f| !is_blank(&f.series)),
            );
        }
        if publisher.is_some() {
            record_prov(
                &mut provenance,
                "publisher",
                !is_blank(&snapshot.publisher),
                external_facts.is_some_and(|f| !is_blank(&f.publisher)),
            );
        }
        if pub_year.is_some() {
            record_prov(
                &mut provenance,
                "pub_year",
                snapshot.pub_year.is_some(),
                external_facts.is_some_and(|f| f.pub_year.is_some()),
            );
        }
        if !isbn_candidates.is_empty() {
            record_prov(
                &mut provenance,
                "isbn_candidates",
                !is_blank(&snapshot.isbn),
                external_facts.is_some_and(|f| !is_blank(&f.isbn)),
            );
        }
        if language.is_some() {
            record_prov(
                &mut provenance,
                "language",
                !is_blank(&snapshot.language),
                external_facts.is_some_and(|f| !is_blank(&f.language)),
            );
        }
        if synopsis.is_some() {
            record_prov(
                &mut provenance,
                "synopsis",
                !is_blank(&snapshot.synopsis),
                external_facts.is_some_and(|f| !is_blank(&f.description)),
            );
        }
        if !tags.is_empty() {
            record_prov(
                &mut provenance,
                "tags",
                !snapshot.tags.is_empty(),
                external_facts.is_some_and(|f| !f.subjects.is_empty()),
            );
        }
        if literary_context.is_some() {
            provenance.insert(
                "literary_context".to_string(),
                llm_prov(Some(model_used.to_string())),
            );
        }
        provenance.insert(
            "cover_art_brief".to_string(),
            llm_prov(Some(model_used.to_string())),
        );

        Ok(BookResearchResult {
            title,
            authors,
            series,
            series_index,
            pub_year,
            publisher,
            isbn_candidates,
            language,
            synopsis,
            tags,
            genres,
            themes,
            key_characters: raw.key_characters,
            literary_context,
            related_books: raw.related_books,
            cover_art_brief: brief,
            confidence,
            provenance,
            model_used: model_used.to_string(),
        })
    }

    /// Mockable local LLM book research backend trait.
    #[async_trait]
    pub trait BookResearchBackend: Send + Sync {
        async fn research(
            &self,
            snapshot: &BookMetadataSnapshot,
            external_facts: Option<&ExternalBookFacts>,
        ) -> Result<BookResearchResult, StudioError>;
    }

    /// Ollama-backed book researcher reusing [`OllamaClient`], [`VramResidencyPolicy`], and
    /// bucketed `num_ctx` (`[4096, 8192, 16384]`).
    pub struct OllamaBookResearcher {
        backend: Arc<dyn DirectorBackend>,
        model: String,
        policy: VramResidencyPolicy,
        num_predict: u32,
        lookup: Option<Arc<dyn MetadataLookupSource>>,
    }

    impl OllamaBookResearcher {
        pub fn new(client: OllamaClient) -> Self {
            Self::with_backend(Arc::new(client))
        }

        pub fn with_backend(backend: Arc<dyn DirectorBackend>) -> Self {
            Self {
                backend,
                model: QWEN4_UNCENSORED_OLLAMA_TAG.to_string(),
                policy: VramResidencyPolicy::default(),
                num_predict: DEFAULT_RESEARCH_NUM_PREDICT,
                lookup: None,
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

        pub fn with_num_predict(mut self, num_predict: u32) -> Self {
            self.num_predict = num_predict.max(256);
            self
        }

        pub fn with_lookup(mut self, lookup: Arc<dyn MetadataLookupSource>) -> Self {
            self.lookup = Some(lookup);
            self
        }

        pub fn model(&self) -> &str {
            &self.model
        }

        pub fn policy(&self) -> VramResidencyPolicy {
            self.policy
        }
    }

    #[async_trait]
    impl BookResearchBackend for OllamaBookResearcher {
        async fn research(
            &self,
            snapshot: &BookMetadataSnapshot,
            external_facts: Option<&ExternalBookFacts>,
        ) -> Result<BookResearchResult, StudioError> {
            let fetched_facts = if external_facts.is_none()
                && let Some(ref lookup) = self.lookup
            {
                lookup.lookup(snapshot).await.ok().flatten()
            } else {
                None
            };
            let facts = external_facts.or(fetched_facts.as_ref());

            let gaps = detect_metadata_gaps(snapshot);
            let messages = build_metadata_research_prompt(snapshot, &gaps, facts);
            let num_ctx = adaptive_num_ctx(&messages, self.num_predict);
            let keep_alive = self.policy.active_keep_alive();
            let schema = research_json_schema();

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

            parse_research_response(&raw, &self.model, snapshot, facts)
        }
    }
}

#[cfg(feature = "native")]
pub use native::{
    BookResearchBackend, DEFAULT_OPEN_LIBRARY_URL, DEFAULT_RESEARCH_NUM_PREDICT,
    ExternalBookFacts, MAX_EXCERPT_CHARS, MetadataLookupSource, OllamaBookResearcher,
    OpenLibraryLookup, build_metadata_research_prompt, parse_research_response,
    research_json_schema,
};
