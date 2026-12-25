//! Pure-Rust FictionBook 2.0 (`.fb2` and `.fb2.zip`) parser using `roxmltree`.

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::Path;

use roxmltree::{Document as XmlDoc, Node};
use zip::ZipArchive;

use crate::error::{FormatError, Result};
use crate::ir::{Block, BlockKind, Chapter, CoverageStatus, Document, SourceItem};
use crate::markup::collect_notices;

const MAX_FB2_BYTES: u64 = 64 * 1024 * 1024;

fn decode_xml_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = rest
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = rest
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    // Check XML declaration encoding attribute for non-UTF-8 FB2 files (e.g., windows-1251).
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(256)]).to_ascii_lowercase();
    if let Some(pos) = head.find("encoding=") {
        let rest = head[pos + 9..].trim_start();
        let quote = rest.as_bytes().first().copied();
        if let Some(q) = quote
            && (q == b'"' || q == b'\'')
                && let Some(end) = rest[1..].find(q as char) {
                    let enc_name = &rest[1..1 + end];
                    if let Some(enc) = encoding_rs::Encoding::for_label(enc_name.as_bytes()) {
                        let (cow, _, _) = enc.decode(bytes);
                        return cow.into_owned();
                    }
                }
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let (cow, _, _) = encoding_rs::WINDOWS_1251.decode(bytes);
    cow.into_owned()
}

fn unwrap_fb2_zip(bytes: &[u8]) -> Result<Vec<u8>> {
    if !bytes.starts_with(b"PK\x03\x04") {
        return Ok(bytes.to_vec());
    }
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| FormatError::Zip(format!("invalid FB2 ZIP archive: {e}")))?;
    let fb2_name = (0..archive.len())
        .find_map(|i| {
            let e = archive.by_index(i).ok()?;
            let n = e.name().to_string();
            if n.to_ascii_lowercase().ends_with(".fb2") {
                Some(n)
            } else {
                None
            }
        })
        .ok_or_else(|| FormatError::InvalidFormat("FB2 ZIP archive contains no .fb2 entry".into()))?;
    let entry = archive
        .by_name(&fb2_name)
        .map_err(|e| FormatError::Zip(format!("cannot open `{fb2_name}`: {e}")))?;
    let mut buf = Vec::with_capacity(entry.size().min(4 * 1024 * 1024) as usize);
    entry.take(MAX_FB2_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_FB2_BYTES {
        return Err(FormatError::InvalidFormat("FB2 entry exceeds size limit".into()));
    }
    Ok(buf)
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => u32::from(b - b'A'),
            b'a'..=b'z' => u32::from(b - b'a' + 26),
            b'0'..=b'9' => u32::from(b - b'0' + 52),
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

fn collect_inline_text(node: Node<'_, '_>) -> String {
    let mut out = String::new();
    for desc in node.descendants() {
        if desc.is_text()
            && let Some(t) = desc.text() {
                out.push_str(t);
            }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_cover_from_xml(xml: &XmlDoc<'_>) -> Option<(String, Vec<u8>)> {
    let root = xml.root_element();
    let title_info = root
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "title-info")?;
    let cover_href = title_info
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "coverpage")
        .and_then(|cp| {
            cp.descendants()
                .find(|n| n.is_element() && n.tag_name().name() == "image")
        })
        .and_then(|img| {
            img.attributes()
                .find(|a| a.name().eq_ignore_ascii_case("href"))
                .map(|a| a.value().trim_start_matches('#').to_string())
        })?;
    if cover_href.is_empty() {
        return None;
    }
    for bin in root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "binary")
    {
        if bin.attribute("id") == Some(cover_href.as_str()) {
            let mime = bin
                .attribute("content-type")
                .unwrap_or("image/jpeg")
                .to_string();
            let raw = bin.text().unwrap_or("");
            if let Some(decoded) = decode_base64(raw)
                && !decoded.is_empty() {
                    return Some((mime, decoded));
                }
        }
    }
    None
}

/// Fast cover extraction from FB2 / FB2.ZIP bytes.
pub fn extract_fb2_cover(bytes: &[u8]) -> Option<(String, Vec<u8>)> {
    let raw = unwrap_fb2_zip(bytes).ok()?;
    let xml_str = decode_xml_bytes(&raw);
    let xml = XmlDoc::parse(&xml_str).ok()?;
    extract_cover_from_xml(&xml)
}

fn push_section_blocks(
    section: Node<'_, '_>,
    source_name: &str,
    default_kind: BlockKind,
    blocks: &mut Vec<Block>,
    count: &mut usize,
    section_title: &mut Option<String>,
) {
    for child in section.children().filter(|n| n.is_element()) {
        match child.tag_name().name() {
            "title" => {
                let text = collect_inline_text(child);
                if !text.is_empty() {
                    if section_title.is_none() {
                        *section_title = Some(text.clone());
                    }
                    *count += 1;
                    let loc = format!("{source_name}:title:{count}");
                    let mut b = Block::new(loc.clone(), BlockKind::Heading, loc, text);
                    b.separator = "\n\n".to_string();
                    blocks.push(b);
                }
            }
            "subtitle" => {
                let text = collect_inline_text(child);
                if !text.is_empty() {
                    *count += 1;
                    let loc = format!("{source_name}:subtitle:{count}");
                    let mut b = Block::new(loc.clone(), BlockKind::Heading, loc, text);
                    b.separator = "\n\n".to_string();
                    blocks.push(b);
                }
            }
            "p" => {
                let text = collect_inline_text(child);
                if !text.is_empty() {
                    *count += 1;
                    let loc = format!("{source_name}:p:{count}");
                    let mut b = Block::new(loc.clone(), default_kind, loc, text);
                    b.separator = "\n\n".to_string();
                    blocks.push(b);
                }
            }
            "empty-line" => {
                *count += 1;
                let loc = format!("{source_name}:break:{count}");
                let mut b = Block::new(loc.clone(), BlockKind::SceneBreak, loc, "* * *");
                b.separator = "\n\n\n".to_string();
                blocks.push(b);
            }
            "epigraph" | "cite" | "annotation" => {
                push_section_blocks(child, source_name, default_kind, blocks, count, section_title);
            }
            "poem" => {
                for stanza in child
                    .children()
                    .filter(|n| n.is_element() && n.tag_name().name() == "stanza")
                {
                    let lines: Vec<String> = stanza
                        .children()
                        .filter(|n| n.is_element() && n.tag_name().name() == "v")
                        .map(collect_inline_text)
                        .filter(|s| !s.is_empty())
                        .collect();
                    if !lines.is_empty() {
                        *count += 1;
                        let loc = format!("{source_name}:poem:{count}");
                        let mut b = Block::new(loc.clone(), default_kind, loc, lines.join("\n"));
                        b.separator = "\n\n".to_string();
                        blocks.push(b);
                    }
                }
            }
            "table" => {
                let rows: Vec<String> = child
                    .children()
                    .filter(|n| n.is_element() && n.tag_name().name() == "tr")
                    .map(|tr| {
                        tr.children()
                            .filter(|c| c.is_element() && matches!(c.tag_name().name(), "th" | "td"))
                            .map(collect_inline_text)
                            .collect::<Vec<_>>()
                            .join(" | ")
                    })
                    .filter(|r| !r.is_empty())
                    .collect();
                if !rows.is_empty() {
                    *count += 1;
                    let loc = format!("{source_name}:table:{count}");
                    let mut b = Block::new(loc.clone(), BlockKind::Table, loc, rows.join("; "));
                    b.separator = "\n\n".to_string();
                    blocks.push(b);
                }
            }
            "section" => {
                push_section_blocks(child, source_name, default_kind, blocks, count, section_title);
            }
            "text-author" => {
                let text = collect_inline_text(child);
                if !text.is_empty() {
                    *count += 1;
                    let loc = format!("{source_name}:author:{count}");
                    let mut b = Block::new(loc.clone(), BlockKind::Caption, loc, text);
                    b.separator = "\n".to_string();
                    blocks.push(b);
                }
            }
            _ => {}
        }
    }
}

/// Parses an FB2 (or zipped `.fb2.zip`) document from raw bytes.
pub fn parse_fb2_bytes(bytes: &[u8], source_name: &str) -> Result<Document> {
    let raw = unwrap_fb2_zip(bytes)?;
    let xml_str = decode_xml_bytes(&raw);
    let xml = XmlDoc::parse(&xml_str)
        .map_err(|e| FormatError::Xml(format!("invalid FB2 XML in `{source_name}`: {e}")))?;

    let root = xml.root_element();
    let fallback_title = Path::new(source_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .to_string();

    let mut title = fallback_title;
    let mut authors = Vec::new();
    let mut language = "en".to_string();
    let mut identifier = String::new();

    if let Some(ti) = root
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "title-info")
    {
        if let Some(t) = ti
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "book-title")
            .map(collect_inline_text)
            .filter(|s| !s.is_empty())
        {
            title = t;
        }
        if let Some(l) = ti
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "lang")
            .map(collect_inline_text)
            .filter(|s| !s.is_empty())
        {
            language = l;
        }
        for a in ti
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "author")
        {
            let first = a
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == "first-name")
                .map(collect_inline_text)
                .unwrap_or_default();
            let middle = a
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == "middle-name")
                .map(collect_inline_text)
                .unwrap_or_default();
            let last = a
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == "last-name")
                .map(collect_inline_text)
                .unwrap_or_default();
            let full = [first, middle, last]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !full.is_empty() {
                authors.push(full);
            }
        }
    }

    if let Some(di) = root
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "document-info")
        && let Some(id) = di
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "id")
            .map(collect_inline_text)
            .filter(|s| !s.is_empty())
        {
            identifier = id;
        }

    let cover_image = extract_cover_from_xml(&xml);

    let mut chapters = Vec::new();
    let mut count = 0usize;
    let mut inventory = Vec::new();
    let mut _seen_ids: HashMap<String, usize> = HashMap::new();

    for body in root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "body")
    {
        let body_name = body.attribute("name").unwrap_or("");
        let is_notes = body_name.eq_ignore_ascii_case("notes")
            || body_name.eq_ignore_ascii_case("footnotes");
        let default_kind = if is_notes {
            BlockKind::Note
        } else {
            BlockKind::Paragraph
        };

        let top_sections: Vec<Node<'_, '_>> = body
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "section")
            .collect();

        if top_sections.is_empty() {
            let mut blocks = Vec::new();
            let mut sec_title = None;
            push_section_blocks(body, source_name, default_kind, &mut blocks, &mut count, &mut sec_title);
            if !blocks.is_empty() {
                let ch_title = sec_title.unwrap_or_else(|| title.clone());
                chapters.push(Chapter::from_blocks(ch_title, blocks));
            }
        } else if is_notes {
            let mut blocks = Vec::new();
            let mut sec_title = Some("Notes".to_string());
            for sec in top_sections {
                push_section_blocks(sec, source_name, BlockKind::Note, &mut blocks, &mut count, &mut sec_title);
            }
            if !blocks.is_empty() {
                chapters.push(Chapter::from_blocks("Notes", blocks));
            }
        } else {
            for (idx, sec) in top_sections.into_iter().enumerate() {
                let mut blocks = Vec::new();
                let mut sec_title = None;
                push_section_blocks(sec, source_name, default_kind, &mut blocks, &mut count, &mut sec_title);
                if !blocks.is_empty() {
                    let ch_title = sec_title.unwrap_or_else(|| format!("Section {}", idx + 1));
                    chapters.push(Chapter::from_blocks(ch_title, blocks));
                }
            }
        }
    }

    let notices = collect_notices(&chapters);
    let status = if chapters.is_empty() {
        CoverageStatus::Blank
    } else {
        CoverageStatus::Readable
    };
    inventory.push(SourceItem::new(source_name, status, ""));

    let mut doc = Document::new(title, "FB2", chapters);
    doc.authors = authors;
    doc.language = language;
    doc.identifier = identifier;
    doc.inventory = inventory;
    doc.notices = notices;
    doc.cover_image = cover_image;
    Ok(doc)
}

/// Parses an FB2 file from disk.
pub fn parse_fb2_file(path: &Path) -> Result<Document> {
    let bytes = std::fs::read(path)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("book.fb2");
    parse_fb2_bytes(&bytes, name)
}
