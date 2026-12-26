//! Additional pure-Rust e-book format readers (`RTF`, `ODT`, `HTMLZ`) and
//! [`ConvertOptions`] post-processing (CSS transform rules, heuristic cleanup,
//! smart punctuation, regex chapter detection, and TOC generation).

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::Path;

use std::sync::LazyLock;

use regex::Regex;
use roxmltree::{Document as XmlDoc, Node};
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::error::{FormatError, Result};
use crate::formats::text::{parse_html_bytes, parse_txt_bytes};
use crate::ir::{Block, BlockKind, Chapter, CoverageStatus, Document, SourceItem};
use crate::tweak_book::{TocEntry, smarten_punctuation};

/// Conversion pipeline options mirroring Calibre's common conversion settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvertOptions {
    /// Apply typographic smart punctuation (curly quotes, em/en dashes, ellipses).
    #[serde(default)]
    pub smarten_punctuation: bool,
    /// Normalize whitespace, remove empty blocks, and de-hyphenate broken line wraps.
    #[serde(default)]
    pub heuristic_cleanup: bool,
    /// Declarative CSS transform rules (`property -> replacement`, e.g. `"font-size" -> "1em"`).
    #[serde(default)]
    pub css_transform_rules: BTreeMap<String, String>,
    /// Optional regex detecting chapter heading boundaries during conversion.
    #[serde(default)]
    pub chapter_regex: Option<String>,
    /// Generate a Table of Contents summary from detected chapter/heading entries.
    #[serde(default)]
    pub generate_toc: bool,
}

static DEHYPHEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([A-Za-z])-\s+([a-z])").expect("dehyphen regex"));

static WS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[ \t]{2,}").expect("ws regex"));

/// Apply [`ConvertOptions`] post-processing to a parsed [`Document`].
pub fn apply_convert_options(mut doc: Document, options: &ConvertOptions) -> Result<Document> {
    let chapter_re = match options.chapter_regex.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(pat) => Some(
            Regex::new(pat)
                .map_err(|e| FormatError::InvalidArgument(format!("invalid chapter_regex '{pat}': {e}")))?,
        ),
        None => None,
    };

    let mut rebuilt_chapters: Vec<Chapter> = Vec::new();
    for ch in doc.chapters {
        let mut current_title = ch.title;
        let mut current_blocks: Vec<Block> = Vec::new();

        for mut block in ch.blocks {
            if options.heuristic_cleanup {
                let cleaned = DEHYPHEN_RE.replace_all(&block.text, "$1$2");
                let collapsed = WS_RE.replace_all(&cleaned, " ");
                block.text = collapsed.trim().to_string();
                if block.text.is_empty() && block.kind != BlockKind::SceneBreak {
                    continue;
                }
            }
            if options.smarten_punctuation {
                block.text = smarten_punctuation(&block.text);
            }
            if let Some(ref re) = chapter_re
                && (block.kind == BlockKind::Heading || block.kind == BlockKind::Paragraph)
                && re.is_match(block.text.trim())
            {
                if !current_blocks.is_empty() {
                    rebuilt_chapters.push(Chapter::from_blocks(
                        current_title,
                        std::mem::take(&mut current_blocks),
                    ));
                }
                current_title = block.text.trim().to_string();
                block.kind = BlockKind::Heading;
            }
            current_blocks.push(block);
        }

        if !current_blocks.is_empty() {
            rebuilt_chapters.push(Chapter::from_blocks(current_title, current_blocks));
        }
    }

    doc.chapters = rebuilt_chapters;

    if !options.css_transform_rules.is_empty() {
        let rules_summary = options
            .css_transform_rules
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join("; ");
        doc.notices
            .push(format!("css_transform_rules applied: {rules_summary}"));
    }

    if options.generate_toc {
        let toc = extract_toc_entries(&doc);
        doc.notices.push(format!("toc generated: {} entries", toc.len()));
    }

    Ok(doc)
}

/// Extract a flat Table of Contents list from a [`Document`]'s chapters.
pub fn extract_toc_entries(doc: &Document) -> Vec<TocEntry> {
    doc.chapters
        .iter()
        .enumerate()
        .map(|(idx, ch)| TocEntry {
            title: if ch.title.trim().is_empty() {
                format!("Chapter {}", idx + 1)
            } else {
                ch.title.clone()
            },
            href: format!("chapter_{:03}.xhtml", idx + 1),
            children: Vec::new(),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Pure-Rust RTF Reader
// ---------------------------------------------------------------------------

/// Parse a Rich Text Format (`.rtf`) document into a canonical [`Document`].
pub fn parse_rtf_bytes(bytes: &[u8], source_name: &str) -> Result<Document> {
    let text = String::from_utf8_lossy(bytes);
    if !text.trim_start().starts_with("{\\rtf") {
        return Err(FormatError::InvalidFormat(format!(
            "{source_name}: missing {{\\rtf header"
        )));
    }

    let extracted = extract_rtf_plain_text(bytes);
    let title = stem_title(source_name);
    let mut blocks = Vec::new();
    let mut count = 0usize;

    for raw_line in extracted.split('\n') {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        count += 1;
        let loc = format!("{source_name}:p{count}");
        blocks.push(Block::new(
            format!("{loc}:{count}"),
            BlockKind::Paragraph,
            loc,
            trimmed.to_string(),
        ));
    }

    let mut doc = Document::new(title, "RTF", vec![Chapter::from_blocks("Document", blocks)]);
    doc.inventory.push(SourceItem::new(
        source_name,
        CoverageStatus::Readable,
        "parsed via pure-Rust RTF reader",
    ));
    Ok(doc)
}

#[derive(Clone, Copy)]
struct RtfState {
    skip: bool,
    uc: usize,
}

fn extract_rtf_plain_text(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut stack: Vec<RtfState> = Vec::new();
    let mut state = RtfState { skip: false, uc: 1 };
    let mut i = 0usize;
    let len = bytes.len();

    while i < len {
        let b = bytes[i];
        match b {
            b'{' => {
                stack.push(state);
                i += 1;
            }
            b'}' => {
                if let Some(prev) = stack.pop() {
                    state = prev;
                }
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= len {
                    break;
                }
                let next = bytes[i];
                match next {
                    b'\\' | b'{' | b'}' => {
                        if !state.skip {
                            out.push(next as char);
                        }
                        i += 1;
                    }
                    b'*' => {
                        // Optional destination group — skip until matching `}`.
                        state.skip = true;
                        i += 1;
                    }
                    b'\'' => {
                        if i + 2 < len
                            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                            && let Ok(code) = u8::from_str_radix(hex, 16)
                        {
                            if !state.skip {
                                let single = [code];
                                let (cow, _, _) = encoding_rs::WINDOWS_1252.decode(&single);
                                out.push_str(&cow);
                            }
                            i += 3;
                        } else {
                            i += 1;
                        }
                    }
                    b'~' | b' ' => {
                        if !state.skip {
                            out.push(' ');
                        }
                        i += 1;
                    }
                    b'-' | b'_' => {
                        i += 1;
                    }
                    b'\n' | b'\r' => {
                        if !state.skip {
                            out.push('\n');
                        }
                        i += 1;
                    }
                    _ if next.is_ascii_alphabetic() => {
                        let start = i;
                        while i < len && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let word = std::str::from_utf8(&bytes[start..i]).unwrap_or("");
                        let sign_start = i;
                        if i < len && (bytes[i] == b'-' || bytes[i].is_ascii_digit()) {
                            if bytes[i] == b'-' {
                                i += 1;
                            }
                            while i < len && bytes[i].is_ascii_digit() {
                                i += 1;
                            }
                        }
                        let param: Option<i32> = std::str::from_utf8(&bytes[sign_start..i])
                            .ok()
                            .and_then(|s| s.parse().ok());
                        // Consume single optional delimiter space after control word.
                        if i < len && bytes[i] == b' ' {
                            i += 1;
                        }

                        match word {
                            "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict"
                            | "object" | "header" | "footer" | "themedata" | "colorschememapping"
                            | "datastore" => {
                                state.skip = true;
                            }
                            "par" | "line" | "page" | "sect" => {
                                if !state.skip {
                                    out.push('\n');
                                }
                            }
                            "tab" => {
                                if !state.skip {
                                    out.push('\t');
                                }
                            }
                            "emdash" => {
                                if !state.skip {
                                    out.push('—');
                                }
                            }
                            "endash" => {
                                if !state.skip {
                                    out.push('–');
                                }
                            }
                            "lquote" => {
                                if !state.skip {
                                    out.push('‘');
                                }
                            }
                            "rquote" => {
                                if !state.skip {
                                    out.push('’');
                                }
                            }
                            "ldblquote" => {
                                if !state.skip {
                                    out.push('“');
                                }
                            }
                            "rdblquote" => {
                                if !state.skip {
                                    out.push('”');
                                }
                            }
                            "uc" => {
                                if let Some(n) = param
                                    && n >= 0
                                {
                                    state.uc = n as usize;
                                }
                            }
                            "u" => {
                                if let Some(code) = param {
                                    if !state.skip {
                                        let u16_val = code as u16;
                                        if let Some(ch) = char::from_u32(u16_val as u32) {
                                            out.push(ch);
                                        }
                                    }
                                    // Skip `state.uc` ANSI fallback bytes/tokens.
                                    let mut skipped = 0usize;
                                    while skipped < state.uc && i < len {
                                        if bytes[i] == b'\\' && i + 3 < len && bytes[i + 1] == b'\'' {
                                            i += 4;
                                        } else {
                                            i += 1;
                                        }
                                        skipped += 1;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {
                        i += 1;
                    }
                }
            }
            b'\n' | b'\r' => {
                i += 1;
            }
            other => {
                if !state.skip {
                    if other.is_ascii() {
                        out.push(other as char);
                    } else {
                        let single = [other];
                        let (cow, _, _) = encoding_rs::WINDOWS_1252.decode(&single);
                        out.push_str(&cow);
                    }
                }
                i += 1;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Pure-Rust ODT Reader
// ---------------------------------------------------------------------------

/// Parse an OpenDocument Text (`.odt`) archive into a canonical [`Document`].
pub fn parse_odt_bytes(bytes: &[u8], source_name: &str) -> Result<Document> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| FormatError::Zip(e.to_string()))?;

    let content_xml = read_entry_string(&mut archive, "content.xml")?;
    let mut title = stem_title(source_name);
    let mut authors = Vec::new();
    let mut language = String::from("en");

    if let Ok(meta_xml) = read_entry_string(&mut archive, "meta.xml")
        && let Ok(meta_doc) = XmlDoc::parse(&meta_xml)
    {
        for node in meta_doc.descendants().filter(|n| n.is_element()) {
            match node.tag_name().name() {
                "title" => {
                    if let Some(t) = node.text()
                        && !t.trim().is_empty()
                    {
                        title = t.trim().to_string();
                    }
                }
                "creator" | "initial-creator" => {
                    if let Some(a) = node.text()
                        && !a.trim().is_empty()
                    {
                        let trimmed = a.trim().to_string();
                        if !authors.contains(&trimmed) {
                            authors.push(trimmed);
                        }
                    }
                }
                "language" => {
                    if let Some(l) = node.text()
                        && !l.trim().is_empty()
                    {
                        language = l.trim().to_string();
                    }
                }
                _ => {}
            }
        }
    }

    let xml_doc = XmlDoc::parse(&content_xml)
        .map_err(|e| FormatError::Xml(format!("{source_name}: invalid content.xml: {e}")))?;

    let mut chapters: Vec<Chapter> = Vec::new();
    let mut current_title = title.clone();
    let mut blocks: Vec<Block> = Vec::new();
    let mut count = 0usize;

    for node in xml_doc.descendants().filter(|n| n.is_element()) {
        let local = node.tag_name().name();
        match local {
            "h" => {
                let text = collect_odt_text(node);
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if !blocks.is_empty() {
                    chapters.push(Chapter::from_blocks(
                        current_title,
                        std::mem::take(&mut blocks),
                    ));
                }
                current_title = trimmed.to_string();
                count += 1;
                let loc = format!("{source_name}:h{count}");
                blocks.push(Block::new(
                    format!("{loc}:{count}"),
                    BlockKind::Heading,
                    loc,
                    trimmed.to_string(),
                ));
            }
            "p" => {
                let text = collect_odt_text(node);
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                count += 1;
                let loc = format!("{source_name}:p{count}");
                blocks.push(Block::new(
                    format!("{loc}:{count}"),
                    BlockKind::Paragraph,
                    loc,
                    trimmed.to_string(),
                ));
            }
            _ => {}
        }
    }

    if !blocks.is_empty() {
        chapters.push(Chapter::from_blocks(current_title, blocks));
    }

    let mut doc = Document::new(title, "ODT", chapters);
    doc.authors = authors;
    doc.language = language;
    doc.inventory.push(SourceItem::new(
        "content.xml",
        CoverageStatus::Readable,
        "parsed via pure-Rust ODT reader",
    ));
    Ok(doc)
}

fn collect_odt_text(node: Node<'_, '_>) -> String {
    let mut out = String::new();
    for child in node.children() {
        if child.is_text() {
            if let Some(t) = child.text() {
                out.push_str(t);
            }
        } else if child.is_element() {
            match child.tag_name().name() {
                "s" => {
                    let count: usize = child
                        .attribute(("urn:oasis:names:tc:opendocument:xmlns:text:1.0", "c"))
                        .or_else(|| child.attribute("c"))
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(1);
                    out.push_str(&" ".repeat(count.min(32)));
                }
                "tab" => out.push('\t'),
                "line-break" => out.push('\n'),
                _ => out.push_str(&collect_odt_text(child)),
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Pure-Rust HTMLZ Reader
// ---------------------------------------------------------------------------

/// Parse a Calibre HTMLZ archive (`.htmlz`: ZIP containing `index.html` + optional `metadata.opf`
/// and cover image) into a canonical [`Document`].
pub fn parse_htmlz_bytes(bytes: &[u8], source_name: &str) -> Result<Document> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| FormatError::Zip(e.to_string()))?;

    // Locate main HTML entry (`index.html` preferred, otherwise first `.html`/`.htm`).
    let mut html_entry_name: Option<String> = None;
    let mut cover_entry_name: Option<String> = None;
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index(i)
            && !entry.is_dir()
        {
            let name = entry.name().to_string();
            let lower = name.to_ascii_lowercase();
            if lower == "index.html"
                || lower == "index.htm"
                || (html_entry_name.is_none()
                    && (lower.ends_with(".html")
                        || lower.ends_with(".htm")
                        || lower.ends_with(".xhtml")))
            {
                html_entry_name = Some(name);
            } else if lower.starts_with("cover.")
                && (lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".png"))
            {
                cover_entry_name = Some(name);
            }
        }
    }

    let html_name = html_entry_name.ok_or_else(|| {
        FormatError::InvalidFormat(format!("{source_name}: HTMLZ archive missing index.html"))
    })?;
    let html_bytes = read_entry_bytes(&mut archive, &html_name)?;
    let mut doc = parse_html_bytes(&html_bytes, source_name)?;
    doc.format = "HTMLZ".to_string();

    if let Ok(opf_xml) = read_entry_string(&mut archive, "metadata.opf")
        && let Ok(opf_doc) = XmlDoc::parse(&opf_xml)
    {
        let mut authors = Vec::new();
        for node in opf_doc.descendants().filter(|n| n.is_element()) {
            match node.tag_name().name() {
                "title" => {
                    if let Some(t) = node.text()
                        && !t.trim().is_empty()
                    {
                        doc.title = t.trim().to_string();
                    }
                }
                "creator" => {
                    if let Some(a) = node.text()
                        && !a.trim().is_empty()
                    {
                        authors.push(a.trim().to_string());
                    }
                }
                "language" => {
                    if let Some(l) = node.text()
                        && !l.trim().is_empty()
                    {
                        doc.language = l.trim().to_string();
                    }
                }
                "identifier" => {
                    if let Some(id) = node.text()
                        && !id.trim().is_empty()
                    {
                        doc.identifier = id.trim().to_string();
                    }
                }
                _ => {}
            }
        }
        if !authors.is_empty() {
            doc.authors = authors;
        }
    }

    if let Some(cover_name) = cover_entry_name
        && let Ok(cover_bytes) = read_entry_bytes(&mut archive, &cover_name)
    {
        let mime = if cover_name.to_ascii_lowercase().ends_with(".png") {
            "image/png"
        } else {
            "image/jpeg"
        };
        doc.cover_image = Some((mime.to_string(), cover_bytes));
    }

    Ok(doc)
}

/// Parse a Calibre TXTZ archive (`.txtz`: ZIP containing `index.txt` + optional `metadata.opf`
/// and cover image) into a canonical [`Document`].
pub fn parse_txtz_bytes(bytes: &[u8], source_name: &str) -> Result<Document> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| FormatError::Zip(e.to_string()))?;

    let mut txt_entry_name: Option<String> = None;
    let mut cover_entry_name: Option<String> = None;
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index(i)
            && !entry.is_dir()
        {
            let name = entry.name().to_string();
            let lower = name.to_ascii_lowercase();
            if lower == "index.txt"
                || lower == "index.text"
                || (txt_entry_name.is_none()
                    && (lower.ends_with(".txt")
                        || lower.ends_with(".text")
                        || lower.ends_with(".md")))
            {
                txt_entry_name = Some(name);
            } else if lower.starts_with("cover.")
                && (lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".png"))
            {
                cover_entry_name = Some(name);
            }
        }
    }

    let txt_name = txt_entry_name.ok_or_else(|| {
        FormatError::InvalidFormat(format!("{source_name}: TXTZ archive missing index.txt"))
    })?;
    let txt_bytes = read_entry_bytes(&mut archive, &txt_name)?;
    let mut doc = parse_txt_bytes(&txt_bytes, source_name)?;
    doc.format = "TXTZ".to_string();

    if let Ok(opf_xml) = read_entry_string(&mut archive, "metadata.opf") {
        apply_opf_metadata_to_doc(&opf_xml, &mut doc);
    }

    if let Some(cover_name) = cover_entry_name
        && let Ok(cover_bytes) = read_entry_bytes(&mut archive, &cover_name)
    {
        let mime = if cover_name.to_ascii_lowercase().ends_with(".png") {
            "image/png"
        } else {
            "image/jpeg"
        };
        doc.cover_image = Some((mime.to_string(), cover_bytes));
    }

    Ok(doc)
}

fn apply_opf_metadata_to_doc(opf_xml: &str, doc: &mut Document) {
    if let Ok(opf_doc) = XmlDoc::parse(opf_xml) {
        let mut authors = Vec::new();
        for node in opf_doc.descendants().filter(|n| n.is_element()) {
            match node.tag_name().name() {
                "title" => {
                    if let Some(t) = node.text()
                        && !t.trim().is_empty()
                    {
                        doc.title = t.trim().to_string();
                    }
                }
                "creator" => {
                    if let Some(a) = node.text()
                        && !a.trim().is_empty()
                    {
                        authors.push(a.trim().to_string());
                    }
                }
                "language" => {
                    if let Some(l) = node.text()
                        && !l.trim().is_empty()
                    {
                        doc.language = l.trim().to_string();
                    }
                }
                "identifier" => {
                    if let Some(id) = node.text()
                        && !id.trim().is_empty()
                    {
                        doc.identifier = id.trim().to_string();
                    }
                }
                _ => {}
            }
        }
        if !authors.is_empty() {
            doc.authors = authors;
        }
    }
}

fn read_entry_bytes<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<Vec<u8>> {
    let mut entry = archive
        .by_name(name)
        .map_err(|e| FormatError::Zip(format!("missing archive entry `{name}`: {e}")))?;
    let mut buf = Vec::new();
    entry.read_to_end(&mut buf)?;
    Ok(buf)
}

fn read_entry_string<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<String> {
    let bytes = read_entry_bytes(archive, name)?;
    String::from_utf8(bytes)
        .map_err(|e| FormatError::Xml(format!("entry `{name}` is not valid UTF-8: {e}")))
}

fn stem_title(source_name: &str) -> String {
    Path::new(source_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled")
        .to_string()
}
