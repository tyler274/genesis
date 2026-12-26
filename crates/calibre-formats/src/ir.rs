//! Canonical Block IR matching `calibre-voicebox`'s offset and coverage invariants.

use serde::{Deserialize, Serialize};

use crate::director_split::Passage;
use crate::error::{FormatError, Result};

/// Coverage status of a source spine item or PDF page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoverageStatus {
    Readable,
    Blank,
    Excluded,
    Unresolved,
}

/// Inventory record describing how a source unit (spine item, PDF page) was classified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceItem {
    pub location: String,
    pub status: CoverageStatus,
    #[serde(default)]
    pub reason: String,
}

impl SourceItem {
    pub fn new(location: impl Into<String>, status: CoverageStatus, reason: impl Into<String>) -> Self {
        Self {
            location: location.into(),
            status,
            reason: reason.into(),
        }
    }
}

/// Semantic kind of a canonical document block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlockKind {
    Paragraph,
    Heading,
    Equation,
    Proof,
    Table,
    Figure,
    Caption,
    Note,
    Reference,
    SceneBreak,
}

impl BlockKind {
    /// Returns true if this block is technical/non-fiction content where dialogue quoting is disabled.
    pub fn is_technical(self) -> bool {
        matches!(
            self,
            Self::Equation | Self::Proof | Self::Figure | Self::Table | Self::Caption
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Paragraph => "paragraph",
            Self::Heading => "heading",
            Self::Equation => "equation",
            Self::Proof => "proof",
            Self::Table => "table",
            Self::Figure => "figure",
            Self::Caption => "caption",
            Self::Note => "note",
            Self::Reference => "reference",
            Self::SceneBreak => "scene-break",
        }
    }
}

/// Exact UTF-8 byte and UTF-16 code-unit span within a source string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TextSpan {
    pub byte_start: usize,
    pub byte_end: usize,
    pub utf16_start: usize,
    pub utf16_end: usize,
}

impl TextSpan {
    /// Constructs a [`TextSpan`] from valid UTF-8 character boundaries in `source`.
    pub fn from_bytes(source: &str, byte_start: usize, byte_end: usize) -> Option<Self> {
        if byte_start > byte_end
            || byte_end > source.len()
            || !source.is_char_boundary(byte_start)
            || !source.is_char_boundary(byte_end)
        {
            return None;
        }
        let utf16_start = utf8_to_utf16_offset(source, byte_start);
        let utf16_end = utf16_start + source[byte_start..byte_end].encode_utf16().count();
        Some(Self {
            byte_start,
            byte_end,
            utf16_start,
            utf16_end,
        })
    }

    /// Slices `source` using the UTF-8 byte boundaries, returning `None` if invalid.
    pub fn slice<'a>(&self, source: &'a str) -> Option<&'a str> {
        source.get(self.byte_start..self.byte_end)
    }
}

/// Converts a UTF-8 byte offset (assumed on a char boundary or clamped back) to a UTF-16 code-unit offset.
pub fn utf8_to_utf16_offset(s: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(s.len());
    let mut boundary = clamped;
    while boundary > 0 && !s.is_char_boundary(boundary) {
        boundary -= 1;
    }
    s[..boundary].encode_utf16().count()
}

/// Converts a UTF-16 code-unit offset to an exact UTF-8 byte offset, if it lands on a scalar boundary.
pub fn utf16_to_utf8_offset(s: &str, utf16_offset: usize) -> Option<usize> {
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if units == utf16_offset {
            return Some(byte_idx);
        }
        units += ch.len_utf16();
        if units > utf16_offset {
            return None;
        }
    }
    if units == utf16_offset {
        Some(s.len())
    } else {
        None
    }
}

fn default_language() -> String {
    "en".to_string()
}

fn default_separator() -> String {
    "\n\n".to_string()
}

/// Canonical block record mirroring `calibre-voicebox/integrations/calibre/document.py::Block`
/// with exact UTF-8 byte and UTF-16 code-unit spans within its owning [`Chapter::text`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub id: String,
    pub kind: BlockKind,
    pub location: String,
    pub text: String,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default)]
    pub mathml: String,
    #[serde(default)]
    pub tex: String,
    #[serde(default)]
    pub warning: String,
    #[serde(default)]
    pub emphasis: bool,
    #[serde(default)]
    pub strong: bool,
    #[serde(default)]
    pub href: String,
    #[serde(default = "default_separator")]
    pub separator: String,
    /// Displayed PDF points `[x0, y0, x1, y1]`, top-left origin.
    #[serde(default)]
    pub bbox: Option<[f64; 4]>,
    /// OCR confidence score (0.0..=1.0), not mathematical correctness.
    #[serde(default)]
    pub confidence: Option<f64>,
    /// Inclusive UTF-8 byte offset within [`Chapter::text`].
    #[serde(default)]
    pub source_start: usize,
    /// Exclusive UTF-8 byte offset within [`Chapter::text`].
    #[serde(default)]
    pub source_end: usize,
    /// Inclusive UTF-16 code-unit offset within [`Chapter::text`].
    #[serde(default)]
    pub source_utf16_start: usize,
    /// Exclusive UTF-16 code-unit offset within [`Chapter::text`].
    #[serde(default)]
    pub source_utf16_end: usize,
}

impl Block {
    pub fn new(
        id: impl Into<String>,
        kind: BlockKind,
        location: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            kind,
            location: location.into(),
            text: text.into(),
            language: default_language(),
            mathml: String::new(),
            tex: String::new(),
            warning: String::new(),
            emphasis: false,
            strong: false,
            href: String::new(),
            separator: default_separator(),
            bbox: None,
            confidence: None,
            source_start: 0,
            source_end: 0,
            source_utf16_start: 0,
            source_utf16_end: 0,
        }
    }

    /// Returns the rendered fragment inserted into `chapter_text` for this block.
    pub fn rendered_text(&self) -> String {
        if self.kind == BlockKind::Equation {
            format!("[Equation at {}]", self.location)
        } else {
            self.text.clone()
        }
    }
}

/// Chapter holding normalized chapter text and its ordered canonical blocks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chapter {
    pub title: String,
    pub text: String,
    pub blocks: Vec<Block>,
}

impl Chapter {
    /// Builds a [`Chapter`] from blocks, computing `chapter_text` identically to
    /// `document.py::chapter_text` and populating exact UTF-8 and UTF-16 source spans.
    pub fn from_blocks(title: impl Into<String>, mut blocks: Vec<Block>) -> Self {
        let approx_len: usize = blocks
            .iter()
            .map(|b| b.separator.len() + b.text.len() + 16)
            .sum();
        let mut raw = String::with_capacity(approx_len);
        let mut raw_spans: Vec<Option<(usize, usize)>> = Vec::with_capacity(blocks.len());

        for block in &blocks {
            if block.kind == BlockKind::SceneBreak {
                raw_spans.push(None);
                continue;
            }
            raw.push_str(&block.separator);
            let start = raw.len();
            if block.kind == BlockKind::Equation {
                use std::fmt::Write as _;
                let _ = write!(raw, "[Equation at {}]", block.location);
            } else {
                raw.push_str(&block.text);
            }
            let end = raw.len();
            raw_spans.push(Some((start, end)));
        }

        let trimmed_start = raw.len() - raw.trim_start().len();
        let trimmed_end = raw.trim_end().len();
        let text = if trimmed_start > trimmed_end {
            String::new()
        } else if trimmed_start == 0 {
            raw.truncate(trimmed_end);
            raw
        } else {
            raw[trimmed_start..trimmed_end].to_string()
        };

        let mut byte_cursor = 0usize;
        let mut utf16_cursor = 0usize;
        let mut end_utf16_cached: Option<usize> = None;

        for (block, span) in blocks.iter_mut().zip(raw_spans) {
            if let Some((rs, re)) = span {
                let s = rs.saturating_sub(trimmed_start).min(text.len());
                let e = re.saturating_sub(trimmed_start).min(text.len());
                if s <= e && text.is_char_boundary(s) && text.is_char_boundary(e) {
                    let u16s = if s >= byte_cursor {
                        utf16_cursor + text[byte_cursor..s].encode_utf16().count()
                    } else {
                        utf8_to_utf16_offset(&text, s)
                    };
                    let u16e = u16s + text[s..e].encode_utf16().count();
                    byte_cursor = e;
                    utf16_cursor = u16e;
                    block.source_start = s;
                    block.source_end = e;
                    block.source_utf16_start = u16s;
                    block.source_utf16_end = u16e;
                }
            } else {
                let pos = text.len();
                let u16p = *end_utf16_cached.get_or_insert_with(|| {
                    utf16_cursor + text[byte_cursor..pos].encode_utf16().count()
                });
                block.source_start = pos;
                block.source_end = pos;
                block.source_utf16_start = u16p;
                block.source_utf16_end = u16p;
            }
        }

        Self {
            title: title.into(),
            text,
            blocks,
        }
    }

    /// Recomputes block spans against `self.text` after PDF line-join normalization.
    pub fn from_text_and_blocks(title: impl Into<String>, text: String, mut blocks: Vec<Block>) -> Self {
        let mut cursor = 0usize;
        let mut utf16_cursor = 0usize;
        let mut needle_buf = String::new();
        for block in &mut blocks {
            if block.kind == BlockKind::SceneBreak {
                block.source_start = cursor;
                block.source_end = cursor;
                block.source_utf16_start = utf16_cursor;
                block.source_utf16_end = utf16_cursor;
                continue;
            }
            let needle: &str = if block.kind == BlockKind::Equation {
                use std::fmt::Write as _;
                needle_buf.clear();
                let _ = write!(needle_buf, "[Equation at {}]", block.location);
                needle_buf.as_str()
            } else {
                block.text.as_str()
            };
            if needle.is_empty() {
                block.source_start = cursor;
                block.source_end = cursor;
                block.source_utf16_start = utf16_cursor;
                block.source_utf16_end = utf16_cursor;
                continue;
            }
            if let Some(rel) = text[cursor..].find(needle) {
                let s = cursor + rel;
                let e = s + needle.len();
                let u16s = utf16_cursor + text[cursor..s].encode_utf16().count();
                let u16e = u16s + text[s..e].encode_utf16().count();
                block.source_start = s;
                block.source_end = e;
                block.source_utf16_start = u16s;
                block.source_utf16_end = u16e;
                cursor = e;
                utf16_cursor = u16e;
            } else {
                // Fallback for de-hyphenated line wraps: anchor at current cursor.
                block.source_start = cursor;
                block.source_end = cursor;
                block.source_utf16_start = utf16_cursor;
                block.source_utf16_end = utf16_cursor;
            }
        }
        Self {
            title: title.into(),
            text,
            blocks,
        }
    }

    /// Returns true if any block in this chapter is technical or carries a warning.
    pub fn is_technical(&self) -> bool {
        self.blocks
            .iter()
            .any(|b| b.kind.is_technical() || !b.warning.is_empty())
    }
}

/// Canonical parsed e-book document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub title: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default)]
    pub identifier: String,
    #[serde(default)]
    pub format: String,
    pub chapters: Vec<Chapter>,
    #[serde(default)]
    pub inventory: Vec<SourceItem>,
    #[serde(default)]
    pub notices: Vec<String>,
    /// Optional extracted cover image as `(mime_type, raw_bytes)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_image: Option<(String, Vec<u8>)>,
}

impl Document {
    pub fn new(title: impl Into<String>, format: impl Into<String>, chapters: Vec<Chapter>) -> Self {
        Self {
            title: title.into(),
            authors: Vec::new(),
            language: default_language(),
            identifier: String::new(),
            format: format.into(),
            chapters,
            inventory: Vec::new(),
            notices: Vec::new(),
            cover_image: None,
        }
    }

    /// Collects all blocks across all chapters in reading order.
    pub fn all_blocks(&self) -> Vec<&Block> {
        self.chapters.iter().flat_map(|c| c.blocks.iter()).collect()
    }

    /// Returns true if every source item has a non-unresolved status and no block carries a warning.
    pub fn is_fully_resolved(&self) -> bool {
        !self
            .inventory
            .iter()
            .any(|item| item.status == CoverageStatus::Unresolved)
            && !self.all_blocks().iter().any(|b| !b.warning.is_empty())
    }
}

/// Verifies that `parts` cover `source` in strict order with no overlap and only whitespace gaps,
/// checking both UTF-8 byte offsets and UTF-16 code-unit offsets (matching `job.py::check_spans`).
pub fn check_spans(source: &str, parts: &[Passage], location: &str) -> Result<()> {
    let mut cursor = 0usize;
    for part in parts {
        while cursor < source.len() {
            let Some(ch) = source[cursor..].chars().next() else {
                break;
            };
            if ch.is_whitespace() {
                cursor += ch.len_utf8();
            } else {
                break;
            }
        }
        let start = part.source_start;
        let end = part.source_end;
        if start != cursor
            || end <= start
            || end > source.len()
            || !source.is_char_boundary(start)
            || !source.is_char_boundary(end)
        {
            return Err(FormatError::SpanCheck(format!(
                "{location}: passage out of order or misaligned at byte {cursor} (got {start}..{end})"
            )));
        }
        let expected_slice = &source[start..end];
        if part.text != expected_slice {
            return Err(FormatError::SpanCheck(format!(
                "{location}: passage text altered at byte {cursor}"
            )));
        }
        let u16_start = utf8_to_utf16_offset(source, start);
        let u16_end = u16_start + expected_slice.encode_utf16().count();
        if part.source_utf16_start != u16_start || part.source_utf16_end != u16_end {
            return Err(FormatError::SpanCheck(format!(
                "{location}: UTF-16 span mismatch at byte {cursor} (expected {u16_start}..{u16_end}, got {}..{})",
                part.source_utf16_start, part.source_utf16_end
            )));
        }
        cursor = end;
    }
    while cursor < source.len() {
        let Some(ch) = source[cursor..].chars().next() else {
            break;
        };
        if ch.is_whitespace() {
            cursor += ch.len_utf8();
        } else {
            return Err(FormatError::SpanCheck(format!(
                "{location}: trailing unspanned source text at byte {cursor}"
            )));
        }
    }
    Ok(())
}

/// Verifies ordered, exact block coverage between expected source blocks and emitted blocks.
pub fn check_block_coverage(expected: &[Block], actual: &[Block], title: &str) -> Result<()> {
    if expected.len() != actual.len() {
        return Err(FormatError::SpanCheck(format!(
            "{title}: block count mismatch (expected {}, got {})",
            expected.len(),
            actual.len()
        )));
    }
    for (exp, act) in expected.iter().zip(actual.iter()) {
        if exp.id != act.id || exp.kind != act.kind || exp.location != act.location {
            return Err(FormatError::SpanCheck(format!(
                "{title}: source block mismatch or out of order at {}",
                act.location
            )));
        }
    }
    Ok(())
}

/// Computes `chapter_text` from a slice of blocks identically to `document.py::chapter_text`.
pub fn chapter_text(blocks: &[Block]) -> String {
    let mut out = String::new();
    for b in blocks {
        if b.kind == BlockKind::SceneBreak {
            continue;
        }
        out.push_str(&b.separator);
        if b.kind == BlockKind::Equation {
            out.push_str(&format!("[Equation at {}]", b.location));
        } else {
            out.push_str(&b.text);
        }
    }
    out.trim().to_string()
}

/// Coalesced reader-facing block merging inline runs (emphasis, inline links) into rich paragraphs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoalescedReaderBlock {
    pub index: usize,
    pub kind: BlockKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mathml: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tex: Option<String>,
}

fn is_structural_block(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::SceneBreak | BlockKind::Equation | BlockKind::Figure | BlockKind::Table
    )
}

fn kinds_inline_compatible(current: BlockKind, incoming: BlockKind) -> bool {
    if is_structural_block(current) || is_structural_block(incoming) {
        return false;
    }
    match current {
        BlockKind::Paragraph => matches!(incoming, BlockKind::Paragraph | BlockKind::Reference),
        BlockKind::Heading | BlockKind::Note | BlockKind::Caption | BlockKind::Proof => {
            incoming == current || incoming == BlockKind::Reference
        }
        BlockKind::Reference => matches!(incoming, BlockKind::Reference),
        BlockKind::SceneBreak | BlockKind::Equation | BlockKind::Figure | BlockKind::Table => false,
    }
}

fn push_escaped_html(out: &mut String, input: &str) {
    let bytes = input.as_bytes();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            _ => continue,
        };
        if i > start {
            out.push_str(&input[start..i]);
        }
        out.push_str(esc);
        start = i + 1;
    }
    if start < input.len() {
        out.push_str(&input[start..]);
    }
}

fn starts_with_scheme_icase_no_ws(trimmed: &str, scheme: &[u8]) -> bool {
    let mut si = 0usize;
    for ch in trimmed.chars() {
        if ch.is_whitespace() || ch.is_control() {
            continue;
        }
        if si >= scheme.len() {
            return true;
        }
        if !ch.is_ascii() || ch.to_ascii_lowercase() as u8 != scheme[si] {
            return false;
        }
        si += 1;
    }
    si == scheme.len()
}

fn safe_inline_href(raw: &str) -> Option<&str> {
    if raw.is_empty() {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return None;
    }
    if starts_with_scheme_icase_no_ws(trimmed, b"javascript:")
        || starts_with_scheme_icase_no_ws(trimmed, b"data:")
        || starts_with_scheme_icase_no_ws(trimmed, b"vbscript:")
    {
        return None;
    }
    Some(trimmed)
}

fn starts_with_closing_punctuation(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if matches!(
        first,
        ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '”' | '’'
    ) {
        return true;
    }
    first == '\'' && matches!(chars.next(), Some('s' | 'S'))
}

fn trim_trailing_inline_ws(open_text: &mut String, open_html: &mut String) {
    while open_text.ends_with(char::is_whitespace) {
        if open_html.ends_with(char::is_whitespace) {
            open_text.pop();
            open_html.pop();
            continue;
        }
        // Step past trailing closed inline tags so whitespace inside e.g. `<strong>hello </strong>`
        // is trimmed cleanly before closing punctuation.
        let mut content_end = open_html.len();
        loop {
            let prefix = &open_html[..content_end];
            if let Some(stripped) = prefix
                .strip_suffix("</em>")
                .or_else(|| prefix.strip_suffix("</strong>"))
                .or_else(|| prefix.strip_suffix("</a>"))
            {
                content_end = stripped.len();
            } else {
                break;
            }
        }
        let Some(ch) = open_html[..content_end].chars().next_back() else {
            break;
        };
        if !ch.is_whitespace() {
            break;
        }
        open_text.pop();
        let ws_start = content_end - ch.len_utf8();
        open_html.drain(ws_start..content_end);
    }
}

fn inline_join_separator(
    separator: &str,
    existing_text: &str,
    incoming_text: &str,
) -> &'static str {
    if separator.is_empty()
        || existing_text.is_empty()
        || incoming_text.is_empty()
        || starts_with_closing_punctuation(incoming_text)
    {
        ""
    } else if separator.chars().any(char::is_whitespace)
        && !existing_text.ends_with(char::is_whitespace)
    {
        " "
    } else {
        ""
    }
}

fn push_run_html(out: &mut String, block: &Block, safe_href: Option<&str>) {
    if let Some(href) = safe_href {
        out.push_str("<a href=\"");
        push_escaped_html(out, href);
        out.push_str("\" class=\"reader-inline-link\">");
    }
    if block.strong {
        out.push_str("<strong>");
    }
    if block.emphasis {
        out.push_str("<em>");
    }
    push_escaped_html(out, &block.text);
    if block.emphasis {
        out.push_str("</em>");
    }
    if block.strong {
        out.push_str("</strong>");
    }
    if safe_href.is_some() {
        out.push_str("</a>");
    }
}

/// Coalesces consecutive inline EPUB/markup runs into rich reader paragraphs with safe HTML.
pub fn coalesce_reader_blocks(blocks: &[Block]) -> Vec<CoalescedReaderBlock> {
    struct OpenBlock {
        kind: BlockKind,
        text: String,
        html: String,
        has_rich_html: bool,
        href: Option<String>,
        mathml: Option<String>,
        tex: Option<String>,
    }

    let mut out: Vec<CoalescedReaderBlock> = Vec::with_capacity(blocks.len());
    let mut current: Option<OpenBlock> = None;

    let flush = |cur: Option<OpenBlock>, out: &mut Vec<CoalescedReaderBlock>| {
        if let Some(open) = cur {
            let index = out.len();
            out.push(CoalescedReaderBlock {
                index,
                kind: open.kind,
                text: open.text,
                html: open.has_rich_html.then_some(open.html),
                href: open.href,
                mathml: open.mathml,
                tex: open.tex,
            });
        }
    };

    for block in blocks {
        let can_merge = current.as_ref().is_some_and(|open| {
            !block.separator.contains('\n') && kinds_inline_compatible(open.kind, block.kind)
        });

        let safe_href = safe_inline_href(&block.href);
        let is_rich = block.emphasis || block.strong || safe_href.is_some();

        if can_merge {
            if let Some(ref mut open) = current {
                if starts_with_closing_punctuation(&block.text) {
                    if open.has_rich_html {
                        trim_trailing_inline_ws(&mut open.text, &mut open.html);
                    } else {
                        while open.text.ends_with(char::is_whitespace) {
                            open.text.pop();
                        }
                    }
                }
                let join = inline_join_separator(&block.separator, &open.text, &block.text);
                if open.has_rich_html {
                    open.html.push_str(join);
                    push_run_html(&mut open.html, block, safe_href);
                } else if is_rich {
                    open.html.reserve(open.text.len() + join.len() + block.text.len() + 32);
                    push_escaped_html(&mut open.html, &open.text);
                    open.html.push_str(join);
                    push_run_html(&mut open.html, block, safe_href);
                    open.has_rich_html = true;
                }
                open.text.push_str(join);
                open.text.push_str(&block.text);
                if open.href.is_none() {
                    open.href = safe_href.map(str::to_string);
                }
                if open.mathml.is_none() && !block.mathml.is_empty() {
                    open.mathml = Some(block.mathml.clone());
                }
                if open.tex.is_none() && !block.tex.is_empty() {
                    open.tex = Some(block.tex.clone());
                }
            }
        } else {
            flush(current.take(), &mut out);
            let mut html = String::new();
            if is_rich {
                html.reserve(block.text.len() + 32);
                push_run_html(&mut html, block, safe_href);
            }
            current = Some(OpenBlock {
                kind: block.kind,
                text: block.text.clone(),
                html,
                has_rich_html: is_rich,
                href: safe_href.map(str::to_string),
                mathml: (!block.mathml.is_empty()).then(|| block.mathml.clone()),
                tex: (!block.tex.is_empty()).then(|| block.tex.clone()),
            });
        }
    }

    flush(current, &mut out);
    out
}

/// Helper to build a [`TextSpan`] for a block relative to a chapter's text.
pub fn block_span(chapter_text: &str, block: &Block) -> Option<TextSpan> {
    TextSpan::from_bytes(chapter_text, block.source_start, block.source_end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_block(
        id: &str,
        kind: BlockKind,
        text: &str,
        separator: &str,
        emphasis: bool,
        href: &str,
    ) -> Block {
        let mut b = Block::new(id, kind, format!("ch.xhtml#{id}"), text);
        b.separator = separator.to_string();
        b.emphasis = emphasis;
        b.href = href.to_string();
        b
    }

    #[test]
    fn coalesce_merges_alice_emphasis_runs_into_single_rich_paragraph() {
        let blocks = vec![
            mk_block("b0", BlockKind::Paragraph, "There was nothing so", "\n\n", false, ""),
            mk_block("b1", BlockKind::Paragraph, "very", " ", true, ""),
            mk_block(
                "b2",
                BlockKind::Paragraph,
                "remarkable in that; nor did Alice think it so",
                " ",
                false,
                "",
            ),
            mk_block("b3", BlockKind::Paragraph, "very", " ", true, ""),
            mk_block("b4", BlockKind::Paragraph, "much out of the way", " ", false, ""),
        ];

        let coalesced = coalesce_reader_blocks(&blocks);
        assert_eq!(coalesced.len(), 1);
        assert_eq!(coalesced[0].index, 0);
        assert_eq!(coalesced[0].kind, BlockKind::Paragraph);
        assert_eq!(
            coalesced[0].text,
            "There was nothing so very remarkable in that; nor did Alice think it so very much out of the way"
        );
        assert_eq!(
            coalesced[0].html.as_deref(),
            Some(
                "There was nothing so <em>very</em> remarkable in that; nor did Alice think it so <em>very</em> much out of the way"
            )
        );
    }

    #[test]
    fn coalesce_suppresses_space_before_closing_punctuation_after_inline_run() {
        let blocks = vec![
            mk_block("b0", BlockKind::Paragraph, "took a ", "\n\n", false, ""),
            mk_block(
                "b1",
                BlockKind::Paragraph,
                "watch out of its waistcoat-pocket",
                "",
                true,
                "",
            ),
            mk_block("b2", BlockKind::Paragraph, ", and looked at it", " ", false, ""),
        ];

        let coalesced = coalesce_reader_blocks(&blocks);
        assert_eq!(coalesced.len(), 1);
        assert_eq!(
            coalesced[0].text,
            "took a watch out of its waistcoat-pocket, and looked at it"
        );
        assert_eq!(
            coalesced[0].html.as_deref(),
            Some("took a <em>watch out of its waistcoat-pocket</em>, and looked at it")
        );

        let spacing_cases = vec![
            mk_block("s0", BlockKind::Paragraph, "Alice ", "\n\n", false, ""),
            mk_block("s1", BlockKind::Paragraph, "said", "", true, ""),
            mk_block("s2", BlockKind::Paragraph, "\"hello\"", " ", false, ""),
            mk_block("s3", BlockKind::Paragraph, "(quietly)", " ", false, ""),
            mk_block("s4", BlockKind::Paragraph, "!”", " ", false, ""),
            mk_block("s5", BlockKind::Paragraph, "she", " ", false, ""),
            mk_block("s6", BlockKind::Paragraph, "added", " ", false, ""),
            mk_block("s7", BlockKind::Paragraph, "’s", " ", false, ""),
            mk_block("s8", BlockKind::Paragraph, "note ", " ", false, ""),
            mk_block("s9", BlockKind::Paragraph, ".", " ", false, ""),
            mk_block("s10", BlockKind::Paragraph, "It", " ", false, ""),
            mk_block("s11", BlockKind::Paragraph, "'s", " ", false, ""),
            mk_block("s12", BlockKind::Paragraph, "fine", " ", false, ""),
            mk_block("s13", BlockKind::Paragraph, "'quote'", " ", false, ""),
        ];
        let coalesced_cases = coalesce_reader_blocks(&spacing_cases);
        assert_eq!(coalesced_cases.len(), 1);
        assert_eq!(
            coalesced_cases[0].text,
            "Alice said \"hello\" (quietly)!” she added’s note. It's fine 'quote'"
        );
    }

    #[test]
    fn coalesce_splits_on_newline_separator_and_respects_empty_and_multi_space_join() {
        let blocks = vec![
            mk_block("b0", BlockKind::Paragraph, "First", "\n\n", false, ""),
            mk_block("b1", BlockKind::Paragraph, "word", "   ", true, ""),
            mk_block("b2", BlockKind::Paragraph, ",", "", false, ""),
            mk_block("b3", BlockKind::Paragraph, "Second paragraph.", "\n\n", false, ""),
        ];

        let coalesced = coalesce_reader_blocks(&blocks);
        assert_eq!(coalesced.len(), 2);
        assert_eq!(coalesced[0].index, 0);
        assert_eq!(coalesced[0].text, "First word,");
        assert_eq!(coalesced[0].html.as_deref(), Some("First <em>word</em>,"));
        assert_eq!(coalesced[1].index, 1);
        assert_eq!(coalesced[1].text, "Second paragraph.");
        assert_eq!(coalesced[1].html, None);
    }

    #[test]
    fn coalesce_preserves_structural_blocks_heading_and_rejects_unsafe_hrefs() {
        let blocks = vec![
            mk_block("h0", BlockKind::Heading, "Chapter I", "\n\n", false, ""),
            mk_block("p0", BlockKind::Paragraph, "Intro", " ", false, ""),
            mk_block("r0", BlockKind::Reference, "note", " ", false, "  JaVaScRiPt:alert(1)  "),
            mk_block("r1", BlockKind::Reference, "safe <link>", " ", false, "https://example.com?a=1&b=2"),
            mk_block("r2", BlockKind::Reference, "bad-data", " ", false, "data:text/html,<script>"),
            mk_block("sb", BlockKind::SceneBreak, "* * *", "", false, ""),
            mk_block("eq", BlockKind::Equation, "E=mc^2", "", false, ""),
            mk_block("fg", BlockKind::Figure, "Figure 1", "", false, ""),
        ];

        let coalesced = coalesce_reader_blocks(&blocks);
        assert_eq!(coalesced.len(), 5);
        assert_eq!(coalesced[0].kind, BlockKind::Heading);
        assert_eq!(coalesced[0].text, "Chapter I");
        assert_eq!(coalesced[1].kind, BlockKind::Paragraph);
        assert_eq!(coalesced[1].text, "Intro note safe <link> bad-data");
        assert_eq!(coalesced[1].href.as_deref(), Some("https://example.com?a=1&b=2"));
        let html = coalesced[1].html.as_deref().expect("html");
        assert!(!html.to_ascii_lowercase().contains("javascript:"));
        assert!(!html.to_ascii_lowercase().contains("data:"));
        assert!(html.contains(
            "<a href=\"https://example.com?a=1&amp;b=2\" class=\"reader-inline-link\">safe &lt;link&gt;</a>"
        ));
        assert_eq!(coalesced[2].kind, BlockKind::SceneBreak);
        assert_eq!(coalesced[3].kind, BlockKind::Equation);
        assert_eq!(coalesced[4].kind, BlockKind::Figure);
        for (i, b) in coalesced.iter().enumerate() {
            assert_eq!(b.index, i);
        }
    }

    #[test]
    fn utf16_offsets_handle_astral_and_cjk() {
        let s = "Hi 😀 物語!";
        let emoji_start = s.find('😀').expect("emoji");
        let emoji_end = emoji_start + '😀'.len_utf8();
        let span = TextSpan::from_bytes(s, emoji_start, emoji_end).expect("span");
        assert_eq!(span.utf16_start, 3);
        assert_eq!(span.utf16_end, 5); // surrogate pair
        assert_eq!(span.slice(s), Some("😀"));
        assert_eq!(utf16_to_utf8_offset(s, 3), Some(emoji_start));
        assert_eq!(utf16_to_utf8_offset(s, 4), None); // middle of surrogate pair
        assert_eq!(utf16_to_utf8_offset(s, 5), Some(emoji_end));
    }

    #[test]
    fn chapter_from_blocks_sets_exact_spans() {
        let mut b1 = Block::new("c:1", BlockKind::Paragraph, "ch.xhtml:line 1", "Avant 😀");
        b1.separator = "\n\n".to_string();
        let mut b2 = Block::new("c:2", BlockKind::Equation, "ch.xhtml#eq1", "x=1");
        b2.separator = " ".to_string();
        let ch = Chapter::from_blocks("Ch 1", vec![b1, b2]);
        assert_eq!(ch.text, "Avant 😀 [Equation at ch.xhtml#eq1]");
        for b in &ch.blocks {
            assert_eq!(&ch.text[b.source_start..b.source_end], b.rendered_text());
            assert_eq!(
                b.source_utf16_start,
                ch.text[..b.source_start].encode_utf16().count()
            );
            assert_eq!(
                b.source_utf16_end,
                ch.text[..b.source_end].encode_utf16().count()
            );
        }
    }

    #[test]
    fn coalesce_renders_distinct_italic_bold_and_bold_italic_runs() {
        let mut strong_block = mk_block("b1", BlockKind::Paragraph, "bold", " ", false, "");
        strong_block.strong = true;

        let mut both_block = mk_block("b3", BlockKind::Paragraph, "both", " ", true, "");
        both_block.strong = true;

        let blocks = vec![
            mk_block("b0", BlockKind::Paragraph, "italic", "\n\n", true, ""),
            strong_block,
            mk_block("b2", BlockKind::Paragraph, "plain", " ", false, ""),
            both_block,
            mk_block("b4", BlockKind::Paragraph, ".", "", false, ""),
        ];

        let coalesced = coalesce_reader_blocks(&blocks);
        assert_eq!(coalesced.len(), 1);
        assert_eq!(coalesced[0].text, "italic bold plain both.");
        assert_eq!(
            coalesced[0].html.as_deref(),
            Some("<em>italic</em> <strong>bold</strong> plain <strong><em>both</em></strong>.")
        );

        let mut only_strong = Block::new("s0", BlockKind::Paragraph, "ch.xhtml#s0", "headline");
        only_strong.strong = true;
        let single = coalesce_reader_blocks(&[only_strong]);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].html.as_deref(), Some("<strong>headline</strong>"));
    }

    #[test]
    fn block_strong_defaults_false_when_omitted_in_serde() {
        let b = Block::new("b0", BlockKind::Paragraph, "ch.xhtml#b0", "hi");
        let mut val = serde_json::to_value(&b).expect("serialize");
        val.as_object_mut().expect("object").remove("strong");
        let decoded: Block = serde_json::from_value(val).expect("deserialize");
        assert!(!decoded.strong);
    }

    #[test]
    fn safe_inline_href_blocks_vbscript_and_control_char_obfuscation() {
        assert_eq!(safe_inline_href("https://example.com/a?x=1"), Some("https://example.com/a?x=1"));
        assert_eq!(safe_inline_href("#section-2"), Some("#section-2"));
        assert_eq!(safe_inline_href(""), None);
        assert_eq!(safe_inline_href("   "), None);
        assert_eq!(safe_inline_href("javascript:alert(1)"), None);
        assert_eq!(safe_inline_href("java\tscript:alert(1)"), None);
        assert_eq!(safe_inline_href("java\nscript:alert(1)"), None);
        assert_eq!(safe_inline_href("java script:alert(1)"), None);
        assert_eq!(safe_inline_href("data:text/html,<script>alert(1)</script>"), None);
        assert_eq!(safe_inline_href("vbscript:msgbox(1)"), None);
        assert_eq!(safe_inline_href("Vb\u{00a0}ScRiPt:msgbox(1)"), None);
        assert_eq!(safe_inline_href("https://example.com/\0bad"), None);
    }
}
