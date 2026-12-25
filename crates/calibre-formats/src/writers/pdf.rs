//! Pure-Rust PDF 1.4 writer with `/Info` metadata, `/Outlines` chapter bookmarks,
//! Standard Type1 Helvetica fonts (`WinAnsiEncoding`), and word-wrapped multi-page
//! text streams compatible with [`crate::formats::pdf::parse_pdf_bytes`].

use std::fmt::Write as _;
use std::path::Path;

use crate::error::{FormatError, Result};
use crate::ir::{BlockKind, Document};

const PAGE_WIDTH: f32 = 612.0; // US Letter width (points)
const PAGE_HEIGHT: f32 = 792.0; // US Letter height (points)
const MARGIN_LEFT: f32 = 54.0;
const MARGIN_RIGHT: f32 = 54.0;
const MARGIN_TOP: f32 = 54.0;
const MARGIN_BOTTOM: f32 = 54.0;

const FONT_BODY_SIZE: f32 = 11.0;
const FONT_BODY_LEADING: f32 = 15.0;
const FONT_HEADING_SIZE: f32 = 16.0;
const FONT_HEADING_LEADING: f32 = 22.0;
const FONT_TITLE_SIZE: f32 = 22.0;
const FONT_TITLE_LEADING: f32 = 28.0;

/// Encode a Rust string to a PDF literal string `(...)`, using WinAnsi when all
/// characters fit in Windows-1252 or UTF-16BE BOM (`\xFE\xFF`) otherwise.
fn encode_pdf_info_string(s: &str) -> Vec<u8> {
    if s.is_ascii() {
        return escape_pdf_literal(s.as_bytes());
    }
    let (encoded, _, had_errors) = encoding_rs::WINDOWS_1252.encode(s);
    if !had_errors {
        return escape_pdf_literal(&encoded);
    }
    let mut utf16 = Vec::with_capacity(2 + s.len() * 2);
    utf16.extend_from_slice(&[0xFE, 0xFF]);
    for unit in s.encode_utf16() {
        utf16.extend_from_slice(&unit.to_be_bytes());
    }
    let mut hex = Vec::with_capacity(2 + utf16.len() * 2);
    hex.push(b'<');
    for b in utf16 {
        let hi = b >> 4;
        let lo = b & 0x0F;
        hex.push(if hi < 10 { b'0' + hi } else { b'A' + (hi - 10) });
        hex.push(if lo < 10 { b'0' + lo } else { b'A' + (lo - 10) });
    }
    hex.push(b'>');
    hex
}

fn encode_winansi_text(s: &str) -> Vec<u8> {
    let mut normalized = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\u{2018}' | '\u{2019}' => normalized.push('\''),
            '\u{201C}' | '\u{201D}' => normalized.push('"'),
            '\u{2013}' => normalized.push('-'),
            '\u{2014}' => normalized.push_str("--"),
            '\u{2026}' => normalized.push_str("..."),
            '\u{00A0}' => normalized.push(' '),
            '\t' => normalized.push_str("    "),
            '\r' | '\n' => normalized.push(' '),
            other => normalized.push(other),
        }
    }
    let (encoded, _, _) = encoding_rs::WINDOWS_1252.encode(&normalized);
    escape_pdf_literal(&encoded)
}

fn escape_pdf_literal(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 2);
    out.push(b'(');
    for &b in raw {
        match b {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'(' => out.extend_from_slice(b"\\("),
            b')' => out.extend_from_slice(b"\\)"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\n' => out.extend_from_slice(b"\\n"),
            other => out.push(other),
        }
    }
    out.push(b')');
    out
}

fn wrap_text_lines(text: &str, max_chars: usize) -> Vec<String> {
    let limit = max_chars.max(16);
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let trimmed = para.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut current = String::new();
        for word in trimmed.split_whitespace() {
            if current.is_empty() {
                current.push_str(word);
            } else if current.chars().count() + 1 + word.chars().count() <= limit {
                current.push(' ');
                current.push_str(word);
            } else {
                lines.push(std::mem::take(&mut current));
                current.push_str(word);
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    lines
}

#[derive(Clone, Copy)]
enum LineStyle {
    Title,
    Heading,
    Body,
}

struct PdfPageBuilder {
    stream: Vec<u8>,
    y: f32,
}

impl PdfPageBuilder {
    fn new() -> Self {
        Self {
            stream: Vec::new(),
            y: PAGE_HEIGHT - MARGIN_TOP,
        }
    }

    fn is_empty(&self) -> bool {
        self.stream.is_empty()
    }

    fn push_line(&mut self, style: LineStyle, text: &str) {
        let (font, size, leading) = match style {
            LineStyle::Title => ("/F2", FONT_TITLE_SIZE, FONT_TITLE_LEADING),
            LineStyle::Heading => ("/F2", FONT_HEADING_SIZE, FONT_HEADING_LEADING),
            LineStyle::Body => ("/F1", FONT_BODY_SIZE, FONT_BODY_LEADING),
        };
        if self.stream.is_empty() {
            self.y -= size;
        } else {
            self.y -= leading;
        }
        let op = format!(
            "BT {font} {size:.1} Tf {MARGIN_LEFT:.1} {:.1} Td ",
            self.y
        );
        self.stream.extend_from_slice(op.as_bytes());
        self.stream.extend_from_slice(&encode_winansi_text(text));
        self.stream.extend_from_slice(b" Tj ET\n");
    }

    fn push_gap(&mut self, pts: f32) {
        if !self.stream.is_empty() {
            self.y -= pts;
        }
    }

    fn needs_page_break(&self, required_height: f32) -> bool {
        !self.stream.is_empty() && (self.y - required_height) < MARGIN_BOTTOM
    }
}

/// Serializes a canonical [`Document`] into a valid PDF 1.4 byte stream.
pub fn write_pdf_bytes(doc: &Document) -> Result<Vec<u8>> {
    if doc.chapters.is_empty() {
        return Err(FormatError::EmptyDocument(
            "cannot write PDF with zero chapters".into(),
        ));
    }

    let content_width = PAGE_WIDTH - MARGIN_LEFT - MARGIN_RIGHT;
    let body_max_chars = (content_width / (FONT_BODY_SIZE * 0.52)) as usize;
    let heading_max_chars = (content_width / (FONT_HEADING_SIZE * 0.56)) as usize;
    let title_max_chars = (content_width / (FONT_TITLE_SIZE * 0.56)) as usize;

    let mut pages: Vec<Vec<u8>> = Vec::new();
    let mut bookmarks: Vec<(String, usize)> = Vec::new(); // (title, 0-based page index)

    // Render cover/title page if title is present.
    let mut cur = PdfPageBuilder::new();
    if !doc.title.trim().is_empty() {
        for line in wrap_text_lines(doc.title.trim(), title_max_chars) {
            cur.push_line(LineStyle::Title, &line);
        }
        if !doc.authors.is_empty() {
            cur.push_gap(8.0);
            let author_line = doc.authors.join(" & ");
            for line in wrap_text_lines(&author_line, heading_max_chars) {
                cur.push_line(LineStyle::Body, &line);
            }
        }
        pages.push(cur.stream);
        cur = PdfPageBuilder::new();
    }

    for (ch_idx, ch) in doc.chapters.iter().enumerate() {
        if !cur.is_empty() {
            pages.push(cur.stream);
            cur = PdfPageBuilder::new();
        }
        let page_index = pages.len();
        let ch_title = if ch.title.trim().is_empty() {
            format!("Chapter {}", ch_idx + 1)
        } else {
            ch.title.trim().to_string()
        };
        bookmarks.push((ch_title.clone(), page_index));

        let first_is_matching_heading = ch
            .blocks
            .first()
            .is_some_and(|b| b.kind == BlockKind::Heading && b.text.trim() == ch_title);
        if !first_is_matching_heading {
            for line in wrap_text_lines(&ch_title, heading_max_chars) {
                if cur.needs_page_break(FONT_HEADING_LEADING) {
                    pages.push(cur.stream);
                    cur = PdfPageBuilder::new();
                }
                cur.push_line(LineStyle::Heading, &line);
            }
            cur.push_gap(8.0);
        }

        for block in &ch.blocks {
            match block.kind {
                BlockKind::Heading => {
                    cur.push_gap(6.0);
                    for line in wrap_text_lines(&block.text, heading_max_chars) {
                        if cur.needs_page_break(FONT_HEADING_LEADING) {
                            pages.push(cur.stream);
                            cur = PdfPageBuilder::new();
                        }
                        cur.push_line(LineStyle::Heading, &line);
                    }
                    cur.push_gap(6.0);
                }
                BlockKind::SceneBreak => {
                    if cur.needs_page_break(FONT_BODY_LEADING * 2.0) {
                        pages.push(cur.stream);
                        cur = PdfPageBuilder::new();
                    }
                    cur.push_gap(6.0);
                    cur.push_line(LineStyle::Body, "* * *");
                    cur.push_gap(6.0);
                }
                BlockKind::Note => {
                    let note_text = format!("Footnote: {}", block.text.trim());
                    for line in wrap_text_lines(&note_text, body_max_chars) {
                        if cur.needs_page_break(FONT_BODY_LEADING) {
                            pages.push(cur.stream);
                            cur = PdfPageBuilder::new();
                        }
                        cur.push_line(LineStyle::Body, &line);
                    }
                    cur.push_gap(4.0);
                }
                BlockKind::Table => {
                    for row in block.text.split("; ") {
                        for line in wrap_text_lines(row, body_max_chars) {
                            if cur.needs_page_break(FONT_BODY_LEADING) {
                                pages.push(cur.stream);
                                cur = PdfPageBuilder::new();
                            }
                            cur.push_line(LineStyle::Body, &line);
                        }
                    }
                    cur.push_gap(6.0);
                }
                BlockKind::Equation => {
                    let expr = if block.text.trim().is_empty() && !block.tex.trim().is_empty() {
                        block.tex.as_str()
                    } else {
                        block.text.as_str()
                    };
                    for line in wrap_text_lines(expr, body_max_chars) {
                        if cur.needs_page_break(FONT_BODY_LEADING) {
                            pages.push(cur.stream);
                            cur = PdfPageBuilder::new();
                        }
                        cur.push_line(LineStyle::Body, &line);
                    }
                    cur.push_gap(4.0);
                }
                BlockKind::Caption
                | BlockKind::Proof
                | BlockKind::Figure
                | BlockKind::Reference
                | BlockKind::Paragraph => {
                    for line in wrap_text_lines(&block.text, body_max_chars) {
                        if cur.needs_page_break(FONT_BODY_LEADING) {
                            pages.push(cur.stream);
                            cur = PdfPageBuilder::new();
                        }
                        cur.push_line(LineStyle::Body, &line);
                    }
                    cur.push_gap(5.0);
                }
            }
        }
    }

    if !cur.is_empty() || pages.is_empty() {
        pages.push(cur.stream);
    }

    // Object numbering:
    // 1: Catalog
    // 2: Pages
    // 3: Font /F1 (Helvetica)
    // 4: Font /F2 (Helvetica-Bold)
    // 5: Info
    // 6..(6 + 2*pages.len()): pairs of (Page, Content)
    // next: Outlines root + outline items (if bookmarks non-empty)
    let mut objects: Vec<Vec<u8>> = Vec::new();
    let num_pages = pages.len();
    let first_page_obj = 6u32;
    let page_obj_ids: Vec<u32> = (0..num_pages)
        .map(|i| first_page_obj + (i as u32) * 2)
        .collect();

    let outlines_obj_id = if bookmarks.is_empty() {
        None
    } else {
        Some(first_page_obj + (num_pages as u32) * 2)
    };

    // 1: Catalog
    let mut catalog = "<< /Type /Catalog /Pages 2 0 R".to_string();
    if let Some(oid) = outlines_obj_id {
        let _ = write!(catalog, " /Outlines {oid} 0 R /PageMode /UseOutlines");
    }
    catalog.push_str(" >>");
    objects.push(catalog.into_bytes());

    // 2: Pages
    let kids: String = page_obj_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    objects.push(
        format!("<< /Type /Pages /Kids [ {kids} ] /Count {num_pages} >>").into_bytes(),
    );

    // 3 & 4: Type1 standard fonts
    objects.push(
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
    );
    objects.push(
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>"
            .to_vec(),
    );

    // 5: Info dict
    let mut info = Vec::new();
    info.extend_from_slice(b"<< /Title ");
    info.extend_from_slice(&encode_pdf_info_string(&doc.title));
    if !doc.authors.is_empty() {
        info.extend_from_slice(b" /Author ");
        info.extend_from_slice(&encode_pdf_info_string(&doc.authors.join(" & ")));
    }
    info.extend_from_slice(b" /Creator (calibre-rs) /Producer (calibre-rs) >>");
    objects.push(info);

    // Page + Content objects
    for (i, stream) in pages.into_iter().enumerate() {
        let content_id = page_obj_ids[i] + 1;
        let page_dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_WIDTH:.0} {PAGE_HEIGHT:.0}] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {content_id} 0 R >>"
        );
        objects.push(page_dict.into_bytes());

        let mut content_obj = Vec::new();
        let header = format!("<< /Length {} >>\nstream\n", stream.len());
        content_obj.extend_from_slice(header.as_bytes());
        content_obj.extend_from_slice(&stream);
        content_obj.extend_from_slice(b"endstream");
        objects.push(content_obj);
    }

    // Outlines root + items
    if let Some(root_id) = outlines_obj_id {
        let first_item_id = root_id + 1;
        let last_item_id = root_id + bookmarks.len() as u32;
        objects.push(
            format!(
                "<< /Type /Outlines /First {first_item_id} 0 R /Last {last_item_id} 0 R /Count {} >>",
                bookmarks.len()
            )
            .into_bytes(),
        );
        for (idx, (title, page_idx)) in bookmarks.iter().enumerate() {
            let item_id = first_item_id + idx as u32;
            let dest_page_id = page_obj_ids[*page_idx];
            let mut item = Vec::new();
            item.extend_from_slice(b"<< /Title ");
            item.extend_from_slice(&encode_pdf_info_string(title));
            let mut tail = format!(" /Parent {root_id} 0 R /Dest [{dest_page_id} 0 R /Fit]");
            if idx > 0 {
                let _ = write!(tail, " /Prev {} 0 R", item_id - 1);
            }
            if idx + 1 < bookmarks.len() {
                let _ = write!(tail, " /Next {} 0 R", item_id + 1);
            }
            tail.push_str(" >>");
            item.extend_from_slice(tail.as_bytes());
            objects.push(item);
        }
    }

    // Serialize PDF body + xref table + trailer.
    let mut pdf: Vec<u8> = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let mut offsets: Vec<usize> = Vec::with_capacity(objects.len());
    for (idx, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        let obj_num = idx + 1;
        let header = format!("{obj_num} 0 obj\n");
        pdf.extend_from_slice(header.as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }

    let xref_offset = pdf.len();
    let total_objs = objects.len() + 1;
    let mut trailer = String::new();
    let _ = writeln!(trailer, "xref\n0 {total_objs}");
    trailer.push_str("0000000000 65535 f \n");
    for off in offsets {
        let _ = writeln!(trailer, "{off:010} 00000 n ");
    }
    let _ = write!(
        trailer,
        "trailer\n<< /Size {total_objs} /Root 1 0 R /Info 5 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"
    );
    pdf.extend_from_slice(trailer.as_bytes());

    Ok(pdf)
}

/// Writes a canonical [`Document`] to a PDF file on disk.
pub fn write_pdf_file(doc: &Document, path: &Path) -> Result<()> {
    let bytes = write_pdf_bytes(doc)?;
    std::fs::write(path, bytes)?;
    Ok(())
}
