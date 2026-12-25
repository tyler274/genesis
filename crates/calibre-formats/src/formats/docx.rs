//! Pure-Rust DOCX parser (ZIP `word/document.xml` headings, paragraphs, tables, notes, oMath flags).

use std::io::{Cursor, Read};
use std::path::Path;

use zip::ZipArchive;

use crate::error::{FormatError, Result};
use crate::ir::{Block, BlockKind, Chapter, CoverageStatus, Document, SourceItem};
use crate::markup::{Element, collect_notices, parse_markup};

const MAX_XML_BYTES: u64 = 64 * 1024 * 1024;

fn read_optional_entry(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
) -> Result<Option<String>> {
    let Ok(entry) = archive.by_name(name) else {
        return Ok(None);
    };
    if entry.size() > MAX_XML_BYTES {
        return Err(FormatError::InvalidFormat(format!(
            "DOCX entry `{name}` exceeds size limit"
        )));
    }
    let mut buf = Vec::with_capacity(entry.size().min(1024 * 1024) as usize);
    entry.take(MAX_XML_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_XML_BYTES {
        return Err(FormatError::InvalidFormat(format!(
            "DOCX entry `{name}` decompressed past size limit"
        )));
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

fn paragraph_style(p: &Element) -> Option<String> {
    let p_pr = p.child_elements().find(|e| e.local_name == "ppr")?;
    let p_style = p_pr.child_elements().find(|e| e.local_name == "pstyle")?;
    p_style
        .attr_local("val")
        .map(|s| s.to_ascii_lowercase())
}

fn style_to_kind(style: Option<&str>) -> BlockKind {
    match style {
        Some(s)
            if s.starts_with("heading")
                || s == "title"
                || s == "subtitle"
                || s == "chapter" =>
        {
            BlockKind::Heading
        }
        Some(s) if s.contains("caption") => BlockKind::Caption,
        Some(s) if s.contains("footnote") || s.contains("endnote") => BlockKind::Note,
        _ => BlockKind::Paragraph,
    }
}

fn extract_paragraph_text(p: &Element) -> (String, bool, usize) {
    let mut out = String::new();
    let mut has_emphasis = false;
    let mut omath_count = 0usize;

    fn walk(el: &Element, out: &mut String, has_emphasis: &mut bool, omath_count: &mut usize) {
        match el.local_name.as_str() {
            "omath" => {
                *omath_count += 1;
                let inner = el.iter_text().split_whitespace().collect::<Vec<_>>().join(" ");
                if !inner.is_empty() {
                    if !out.is_empty() && !out.ends_with(' ') {
                        out.push(' ');
                    }
                    out.push_str(&inner);
                }
                return;
            }
            "omathpara" => {
                for child in el.child_elements() {
                    walk(child, out, has_emphasis, omath_count);
                }
                return;
            }
            "rpr" => {
                if el.find_first("b").is_some() || el.find_first("i").is_some() {
                    *has_emphasis = true;
                }
                return;
            }
            "t" => {
                out.push_str(&el.iter_text());
                return;
            }
            "tab" => {
                out.push(' ');
                return;
            }
            "br" => {
                out.push(' ');
                return;
            }
            _ => {}
        }
        for child in el.child_elements() {
            walk(child, out, has_emphasis, omath_count);
        }
    }

    walk(p, &mut out, &mut has_emphasis, &mut omath_count);
    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    (collapsed, has_emphasis, omath_count)
}

fn extract_table(tbl: &Element, source_name: &str, count: &mut usize) -> Option<Block> {
    let mut rows_text = Vec::new();
    for tr in tbl.child_elements().filter(|e| e.local_name == "tr") {
        let mut cells = Vec::new();
        for tc in tr.child_elements().filter(|e| e.local_name == "tc") {
            let mut paras = Vec::new();
            for p in tc.child_elements().filter(|e| e.local_name == "p") {
                let (text, _, _) = extract_paragraph_text(p);
                if !text.is_empty() {
                    paras.push(text);
                }
            }
            cells.push(paras.join(" "));
        }
        if cells.iter().any(|c| !c.is_empty()) {
            rows_text.push(cells.join(" | "));
        }
    }
    if rows_text.is_empty() {
        return None;
    }
    *count += 1;
    let loc = format!("{source_name}:table {}", tbl.line.max(1));
    let mut block = Block::new(
        format!("{loc}:{count}"),
        BlockKind::Table,
        loc,
        rows_text.join("; "),
    );
    block.separator = "\n\n".to_string();
    Some(block)
}

/// Parses a DOCX archive from raw bytes into a canonical [`Document`].
pub fn parse_docx_bytes(bytes: &[u8], source_name: &str) -> Result<Document> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| FormatError::EncryptedOrDrm(format!(
            "cannot read DOCX `{source_name}` (encrypted or corrupt ZIP): {e}"
        )))?;

    let document_xml = read_optional_entry(&mut archive, "word/document.xml")?
        .ok_or_else(|| FormatError::InvalidFormat("DOCX missing word/document.xml".into()))?;
    let footnotes_xml = read_optional_entry(&mut archive, "word/footnotes.xml")?;
    let endnotes_xml = read_optional_entry(&mut archive, "word/endnotes.xml")?;
    let core_xml = read_optional_entry(&mut archive, "docProps/core.xml")?;

    let mut title = Path::new(source_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .to_string();
    let mut authors = Vec::new();
    if let Some(core) = core_xml {
        let core_dom = parse_markup(&core);
        if let Some(t) = core_dom
            .find_first("title")
            .map(|e| e.iter_text().trim().to_string())
            .filter(|s| !s.is_empty())
        {
            title = t;
        }
        if let Some(a) = core_dom
            .find_first("creator")
            .map(|e| e.iter_text().trim().to_string())
            .filter(|s| !s.is_empty())
        {
            authors.push(a);
        }
    }

    let dom = parse_markup(&document_xml);
    let body = dom
        .find_first("body")
        .ok_or_else(|| FormatError::InvalidFormat("DOCX word/document.xml missing <w:body>".into()))?;

    let mut chapters: Vec<Chapter> = Vec::new();
    let mut blocks: Vec<Block> = Vec::new();
    let mut chapter_title = title.clone();
    let mut count = 0usize;

    for child in body.child_elements() {
        match child.local_name.as_str() {
            "p" => {
                let style = paragraph_style(child);
                let kind = style_to_kind(style.as_deref());
                let (text, emphasis, omath_count) = extract_paragraph_text(child);
                if text.is_empty() && omath_count == 0 {
                    continue;
                }
                if kind == BlockKind::Heading && !blocks.is_empty() {
                    chapters.push(Chapter::from_blocks(
                        chapter_title.clone(),
                        std::mem::take(&mut blocks),
                    ));
                }
                if kind == BlockKind::Heading && !text.is_empty() {
                    chapter_title = text.clone();
                }
                count += 1;
                let loc = format!("{source_name}:line {}", child.line.max(1));
                let block_kind = if omath_count > 0 {
                    BlockKind::Equation
                } else {
                    kind
                };
                let mut b = Block::new(format!("{loc}:{count}"), block_kind, loc, text);
                b.emphasis = emphasis;
                b.separator = "\n\n".to_string();
                if omath_count > 0 {
                    b.warning =
                        "Native Word oMath equation requires structured MathML conversion."
                            .to_string();
                }
                blocks.push(b);
            }
            "tbl" => {
                if let Some(tbl_block) = extract_table(child, source_name, &mut count) {
                    blocks.push(tbl_block);
                }
            }
            _ => {}
        }
    }

    // Append footnotes and endnotes as Note blocks.
    for (note_file, xml_opt) in [
        ("word/footnotes.xml", footnotes_xml),
        ("word/endnotes.xml", endnotes_xml),
    ] {
        let Some(xml) = xml_opt else {
            continue;
        };
        let note_dom = parse_markup(&xml);
        let mut notes = Vec::new();
        note_dom.find_all("footnote", &mut notes);
        note_dom.find_all("endnote", &mut notes);
        for note in notes {
            let note_id = note.attr_local("id").unwrap_or("");
            // Skip Word separator notes (id="-1" or "0").
            if matches!(note_id, "-1" | "0") {
                continue;
            }
            let mut paras = Vec::new();
            for p in note.child_elements().filter(|e| e.local_name == "p") {
                let (t, _, omath_count) = extract_paragraph_text(p);
                if !t.is_empty() || omath_count > 0 {
                    paras.push((t, omath_count));
                }
            }
            if paras.is_empty() {
                continue;
            }
            let joined = paras
                .iter()
                .map(|(t, _)| t.as_str())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let total_omath: usize = paras.iter().map(|(_, c)| *c).sum();
            count += 1;
            let loc = format!("{note_file}#{note_id}");
            let kind = if total_omath > 0 {
                BlockKind::Equation
            } else {
                BlockKind::Note
            };
            let mut b = Block::new(format!("{loc}:{count}"), kind, loc, joined);
            b.separator = "\n\n".to_string();
            if total_omath > 0 {
                b.warning = "Native Word oMath equation in note requires MathML conversion.".into();
            }
            blocks.push(b);
        }
    }

    if !blocks.is_empty() {
        chapters.push(Chapter::from_blocks(chapter_title, blocks));
    }

    let notices = collect_notices(&chapters);
    let status = if chapters.is_empty() {
        CoverageStatus::Blank
    } else if chapters.iter().any(|c| c.blocks.iter().any(|b| !b.warning.is_empty())) {
        CoverageStatus::Unresolved
    } else {
        CoverageStatus::Readable
    };
    let mut doc = Document::new(title, "DOCX", chapters);
    doc.authors = authors;
    doc.inventory.push(SourceItem::new(source_name, status, ""));
    doc.notices = notices;
    Ok(doc)
}

/// Parses a DOCX file from disk.
pub fn parse_docx_file(path: &Path) -> Result<Document> {
    let bytes = std::fs::read(path)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("book.docx");
    parse_docx_bytes(&bytes, name)
}
