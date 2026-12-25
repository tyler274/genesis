//! Pure-Rust MOBI (version 6) and AZW3/KF8-style (version 8) PalmDB writer using
//! PalmDOC LZ77 compression ([`crate::formats::mobi::palmdoc_compress`]), UTF-8
//! encoding (`65001`), EXTH metadata (`100` author, `104` identifier, `201` cover
//! offset, `503` title, `524` language), and optional embedded cover image record.
//!
//! Output round-trips cleanly against [`crate::formats::mobi::parse_mobi_bytes`]
//! and [`crate::formats::mobi::extract_mobi_cover`].

use std::fmt::Write as _;
use std::path::Path;

use crate::error::{FormatError, Result};
use crate::formats::mobi::palmdoc_compress;
use crate::ir::{Block, BlockKind, Document};
use crate::markup::escape_xml;

const MAX_RECORD_BYTES: usize = 4096;
const MOBI_HEADER_LEN: u32 = 232;
const MOBI_EOF_RECORD: [u8; 4] = [0xE9, 0x8E, 0x0D, 0x0A];

fn render_block_html(block: &Block) -> String {
    match block.kind {
        BlockKind::Heading => format!("<h2>{}</h2>", escape_xml(&block.text)),
        BlockKind::SceneBreak => "<hr/>".to_string(),
        BlockKind::Equation => {
            let expr = if block.text.trim().is_empty() && !block.tex.trim().is_empty() {
                block.tex.as_str()
            } else {
                block.text.as_str()
            };
            format!("<p><em>{}</em></p>", escape_xml(expr))
        }
        BlockKind::Note => format!(
            "<aside role=\"doc-footnote\"><p>{}</p></aside>",
            escape_xml(&block.text)
        ),
        BlockKind::Caption => format!("<figcaption>{}</figcaption>", escape_xml(&block.text)),
        BlockKind::Proof => format!("<p>{}</p>", escape_xml(&block.text)),
        BlockKind::Table => {
            let mut out = String::from("<table>");
            for row in block.text.split("; ") {
                out.push_str("<tr>");
                for cell in row.split(" | ") {
                    let _ = write!(out, "<td>{}</td>", escape_xml(cell));
                }
                out.push_str("</tr>");
            }
            out.push_str("</table>");
            out
        }
        BlockKind::Figure => format!("<figure><figcaption>{}</figcaption></figure>", escape_xml(&block.text)),
        BlockKind::Reference => {
            let href = if block.href.is_empty() {
                "#"
            } else {
                block.href.as_str()
            };
            format!(
                "<p><a href=\"{}\">{}</a></p>",
                escape_xml(href),
                escape_xml(&block.text)
            )
        }
        BlockKind::Paragraph => {
            if block.emphasis {
                format!("<p><em>{}</em></p>", escape_xml(&block.text))
            } else {
                format!("<p>{}</p>", escape_xml(&block.text))
            }
        }
    }
}

fn render_mobi_html(doc: &Document) -> String {
    let mut body = String::new();
    for ch in &doc.chapters {
        let title = ch.title.trim();
        let first_is_matching_heading = !title.is_empty()
            && ch
                .blocks
                .first()
                .is_some_and(|b| b.kind == BlockKind::Heading && b.text.trim() == title);
        if !title.is_empty() && !first_is_matching_heading {
            let _ = writeln!(body, "<h1>{}</h1>", escape_xml(title));
        }
        for block in &ch.blocks {
            let _ = writeln!(body, "{}", render_block_html(block));
        }
    }
    let lang = if doc.language.trim().is_empty() {
        "en"
    } else {
        doc.language.as_str()
    };
    format!(
        "<!DOCTYPE html><html lang=\"{lang}\"><head><meta charset=\"utf-8\"/><title>{title}</title></head><body>\n{body}</body></html>",
        lang = escape_xml(lang),
        title = escape_xml(&doc.title),
    )
}

fn split_utf8_chunks(text: &str, max_bytes: usize) -> Vec<&[u8]> {
    let bytes = text.as_bytes();
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < bytes.len() {
        let mut end = (start + max_bytes).min(bytes.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            end = (start + 1).min(bytes.len());
            while end < bytes.len() && !text.is_char_boundary(end) {
                end += 1;
            }
        }
        chunks.push(&bytes[start..end]);
        start = end;
    }
    chunks
}

fn push_exth_record(buf: &mut Vec<u8>, rec_type: u32, payload: &[u8]) {
    let rec_len = (8 + payload.len()) as u32;
    buf.extend_from_slice(&rec_type.to_be_bytes());
    buf.extend_from_slice(&rec_len.to_be_bytes());
    buf.extend_from_slice(payload);
}

fn build_exth(doc: &Document, has_cover: bool) -> Vec<u8> {
    let mut records = Vec::new();
    let mut count = 0u32;

    for author in &doc.authors {
        let trimmed = author.trim();
        if !trimmed.is_empty() {
            push_exth_record(&mut records, 100, trimmed.as_bytes());
            count += 1;
        }
    }
    if !doc.identifier.trim().is_empty() {
        push_exth_record(&mut records, 104, doc.identifier.trim().as_bytes());
        count += 1;
    }
    if has_cover {
        push_exth_record(&mut records, 201, &0u32.to_be_bytes());
        count += 1;
    }
    if !doc.title.trim().is_empty() {
        push_exth_record(&mut records, 503, doc.title.trim().as_bytes());
        count += 1;
    }
    let lang = if doc.language.trim().is_empty() {
        "en"
    } else {
        doc.language.trim()
    };
    push_exth_record(&mut records, 524, lang.as_bytes());
    count += 1;

    let raw_len = 12 + records.len();
    let pad = (4 - (raw_len % 4)) % 4;
    let total_len = (raw_len + pad) as u32;

    let mut exth = Vec::with_capacity(total_len as usize);
    exth.extend_from_slice(b"EXTH");
    exth.extend_from_slice(&total_len.to_be_bytes());
    exth.extend_from_slice(&count.to_be_bytes());
    exth.extend_from_slice(&records);
    exth.resize(exth.len() + pad, 0);
    exth
}

fn build_palmdb_container(doc: &Document, mobi_version: u32) -> Result<Vec<u8>> {
    if doc.chapters.is_empty() {
        return Err(FormatError::EmptyDocument(
            "cannot write MOBI/AZW3 with zero chapters".into(),
        ));
    }

    let html = render_mobi_html(doc);
    let text_length = html.len() as u32;
    let text_chunks = split_utf8_chunks(&html, MAX_RECORD_BYTES);
    let compressed_text: Vec<Vec<u8>> = text_chunks
        .iter()
        .map(|chunk| palmdoc_compress(chunk))
        .collect();
    let text_record_count = compressed_text.len() as u16;

    let cover_bytes: Option<&[u8]> = doc
        .cover_image
        .as_ref()
        .map(|(_, b)| b.as_slice())
        .filter(|b| b.len() > 16);
    let has_cover = cover_bytes.is_some();

    let first_non_book_index = 1u32 + compressed_text.len() as u32;
    let first_image_index = if has_cover {
        first_non_book_index
    } else {
        u32::MAX
    };

    let exth = build_exth(doc, has_cover);
    let full_name = doc.title.trim().as_bytes();
    let full_name_offset = 16u32 + MOBI_HEADER_LEN + exth.len() as u32;
    let full_name_length = full_name.len() as u32;

    // Record 0: 16-byte PalmDOC header + 232-byte MOBI header + EXTH + full title.
    let mut rec0 = Vec::with_capacity((full_name_offset + full_name_length) as usize);
    // PalmDOC header (16 bytes)
    rec0.extend_from_slice(&2u16.to_be_bytes()); // compression = PalmDOC LZ77
    rec0.extend_from_slice(&0u16.to_be_bytes()); // unused
    rec0.extend_from_slice(&text_length.to_be_bytes());
    rec0.extend_from_slice(&text_record_count.to_be_bytes());
    rec0.extend_from_slice(&(MAX_RECORD_BYTES as u16).to_be_bytes());
    rec0.extend_from_slice(&0u16.to_be_bytes()); // encryption = none
    rec0.extend_from_slice(&0u16.to_be_bytes()); // unknown

    // MOBI header (232 bytes starting at offset 16)
    let mut mobi = vec![0u8; MOBI_HEADER_LEN as usize];
    mobi[0..4].copy_from_slice(b"MOBI");
    mobi[4..8].copy_from_slice(&MOBI_HEADER_LEN.to_be_bytes());
    mobi[8..12].copy_from_slice(&2u32.to_be_bytes()); // MOBI type = Book
    mobi[12..16].copy_from_slice(&65001u32.to_be_bytes()); // UTF-8
    mobi[16..20].copy_from_slice(&0x1234_5678u32.to_be_bytes()); // unique ID
    mobi[20..24].copy_from_slice(&mobi_version.to_be_bytes()); // 6 (MOBI) or 8 (AZW3/KF8)
    for off in (24..64).step_by(4) {
        mobi[off..off + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    }
    mobi[64..68].copy_from_slice(&first_non_book_index.to_be_bytes());
    mobi[68..72].copy_from_slice(&full_name_offset.to_be_bytes());
    mobi[72..76].copy_from_slice(&full_name_length.to_be_bytes());
    mobi[76..80].copy_from_slice(&0x0009u32.to_be_bytes()); // English locale
    mobi[88..92].copy_from_slice(&mobi_version.to_be_bytes()); // min version
    mobi[92..96].copy_from_slice(&first_image_index.to_be_bytes());
    // HUFF record offset/count = 0
    mobi[112..116].copy_from_slice(&0x40u32.to_be_bytes()); // EXTH flag
    // Unused index pointers
    for off in [192usize, 196, 200, 204, 208, 212] {
        mobi[off..off + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    }
    // Extra record data flags (offset 16 + 226 = 242 -> mobi[226..228]) = 0
    rec0.extend_from_slice(&mobi);
    rec0.extend_from_slice(&exth);
    rec0.extend_from_slice(full_name);

    // Assemble all PalmDB records.
    let mut records: Vec<&[u8]> = Vec::with_capacity(2 + compressed_text.len() + usize::from(has_cover));
    records.push(&rec0);
    for chunk in &compressed_text {
        records.push(chunk);
    }
    if let Some(cover) = cover_bytes {
        records.push(cover);
    }
    records.push(&MOBI_EOF_RECORD);

    let num_records = records.len() as u16;
    let table_len = records.len() * 8;
    let first_record_offset = 78 + table_len + 2; // 2-byte PalmDB gap

    let mut out = Vec::with_capacity(first_record_offset + records.iter().map(|r| r.len()).sum::<usize>());

    // PalmDB 78-byte header
    let mut db_name = [0u8; 32];
    let safe_name = doc
        .title
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() { b } else { b'_' })
        .take(31)
        .collect::<Vec<_>>();
    db_name[..safe_name.len()].copy_from_slice(&safe_name);
    out.extend_from_slice(&db_name); // 0..32
    out.extend_from_slice(&0u16.to_be_bytes()); // attributes 32..34
    out.extend_from_slice(&0u16.to_be_bytes()); // version 34..36
    out.extend_from_slice(&0u32.to_be_bytes()); // ctime 36..40
    out.extend_from_slice(&0u32.to_be_bytes()); // mtime 40..44
    out.extend_from_slice(&0u32.to_be_bytes()); // backup_time 44..48
    out.extend_from_slice(&0u32.to_be_bytes()); // mod_num 48..52
    out.extend_from_slice(&0u32.to_be_bytes()); // app_info 52..56
    out.extend_from_slice(&0u32.to_be_bytes()); // sort_info 56..60
    out.extend_from_slice(b"BOOKMOBI"); // type + creator 60..68
    out.extend_from_slice(&1u32.to_be_bytes()); // unique_id_seed 68..72
    out.extend_from_slice(&0u32.to_be_bytes()); // next_record_list_id 72..76
    out.extend_from_slice(&num_records.to_be_bytes()); // 76..78

    // Record offset table
    let mut cursor = first_record_offset;
    for (idx, rec) in records.iter().enumerate() {
        out.extend_from_slice(&(cursor as u32).to_be_bytes());
        out.push(0); // attributes
        let uid = (idx as u32) & 0x00FF_FFFF;
        out.push(((uid >> 16) & 0xFF) as u8);
        out.push(((uid >> 8) & 0xFF) as u8);
        out.push((uid & 0xFF) as u8);
        cursor += rec.len();
    }
    out.extend_from_slice(&[0u8, 0u8]); // 2-byte PalmDB header gap

    for rec in records {
        out.extend_from_slice(rec);
    }

    Ok(out)
}

/// Serializes a canonical [`Document`] into a MOBI (version 6, UTF-8, PalmDOC LZ77) file in memory.
pub fn write_mobi_bytes(doc: &Document) -> Result<Vec<u8>> {
    build_palmdb_container(doc, 6)
}

/// Writes a canonical [`Document`] to a `.mobi` file on disk.
pub fn write_mobi_file(doc: &Document, path: &Path) -> Result<()> {
    let bytes = write_mobi_bytes(doc)?;
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Serializes a canonical [`Document`] into a KF8/AZW3-tagged (version 8, UTF-8, PalmDOC LZ77) container in memory.
pub fn write_azw3_bytes(doc: &Document) -> Result<Vec<u8>> {
    build_palmdb_container(doc, 8)
}

/// Writes a canonical [`Document`] to an `.azw3` file on disk.
pub fn write_azw3_file(doc: &Document, path: &Path) -> Result<()> {
    let bytes = write_azw3_bytes(doc)?;
    std::fs::write(path, bytes)?;
    Ok(())
}
