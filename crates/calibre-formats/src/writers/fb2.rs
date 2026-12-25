//! Pure-Rust FictionBook 2.0 (`.fb2`) XML writer.

use std::fmt::Write as _;
use std::path::Path;

use crate::error::{FormatError, Result};
use crate::ir::{Block, BlockKind, Document};
use crate::markup::escape_xml;

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn encode_base64_wrapped(input: &[u8]) -> String {
    let mut raw = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        raw.push(BASE64_TABLE[((triple >> 18) & 0x3F) as usize] as char);
        raw.push(BASE64_TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            raw.push(BASE64_TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            raw.push('=');
        }
        if chunk.len() > 2 {
            raw.push(BASE64_TABLE[(triple & 0x3F) as usize] as char);
        } else {
            raw.push('=');
        }
    }
    let mut out = String::with_capacity(raw.len() + raw.len() / 76 + 1);
    for line in raw.as_bytes().chunks(76) {
        out.push_str(std::str::from_utf8(line).unwrap_or(""));
        out.push('\n');
    }
    out
}

fn cover_id_and_mime(doc: &Document) -> Option<(&'static str, &str, &[u8])> {
    doc.cover_image.as_ref().map(|(mime, bytes)| {
        let id = if mime.to_ascii_lowercase().contains("png") {
            "cover.png"
        } else {
            "cover.jpg"
        };
        (id, mime.as_str(), bytes.as_slice())
    })
}

fn write_author_xml(out: &mut String, author: &str) {
    let parts: Vec<&str> = author.split_whitespace().collect();
    if parts.is_empty() {
        return;
    }
    out.push_str("      <author>\n");
    match parts.as_slice() {
        [only] => {
            let _ = writeln!(out, "        <first-name>{}</first-name>", escape_xml(only));
        }
        [first, last] => {
            let _ = writeln!(out, "        <first-name>{}</first-name>", escape_xml(first));
            let _ = writeln!(out, "        <last-name>{}</last-name>", escape_xml(last));
        }
        [first, middle @ .., last] => {
            let _ = writeln!(out, "        <first-name>{}</first-name>", escape_xml(first));
            let _ = writeln!(
                out,
                "        <middle-name>{}</middle-name>",
                escape_xml(&middle.join(" "))
            );
            let _ = writeln!(out, "        <last-name>{}</last-name>", escape_xml(last));
        }
        [] => {}
    }
    out.push_str("      </author>\n");
}

fn write_block_fb2(out: &mut String, block: &Block, notes: &mut Vec<String>) {
    match block.kind {
        BlockKind::Heading => {
            let _ = writeln!(out, "      <subtitle>{}</subtitle>", escape_xml(&block.text));
        }
        BlockKind::SceneBreak => {
            out.push_str("      <empty-line/>\n");
        }
        BlockKind::Note => {
            notes.push(block.text.clone());
            let note_idx = notes.len();
            let _ = writeln!(
                out,
                "      <p><a l:href=\"#note-{note_idx}\" type=\"note\">[{note_idx}]</a></p>"
            );
        }
        BlockKind::Caption => {
            let _ = writeln!(
                out,
                "      <text-author>{}</text-author>",
                escape_xml(&block.text)
            );
        }
        BlockKind::Table => {
            out.push_str("      <table>\n");
            for row in block.text.split("; ") {
                out.push_str("        <tr>");
                for cell in row.split(" | ") {
                    let _ = write!(out, "<td>{}</td>", escape_xml(cell));
                }
                out.push_str("</tr>\n");
            }
            out.push_str("      </table>\n");
        }
        BlockKind::Proof => {
            let _ = writeln!(
                out,
                "      <cite><p>{}</p></cite>",
                escape_xml(&block.text)
            );
        }
        BlockKind::Equation => {
            let text = if block.text.trim().is_empty() && !block.tex.trim().is_empty() {
                block.tex.as_str()
            } else {
                block.text.as_str()
            };
            let _ = writeln!(out, "      <p>{}</p>", escape_xml(text));
        }
        BlockKind::Reference => {
            let href = if block.href.is_empty() {
                "#"
            } else {
                block.href.as_str()
            };
            let _ = writeln!(
                out,
                "      <p><a l:href=\"{}\">{}</a></p>",
                escape_xml(href),
                escape_xml(&block.text)
            );
        }
        BlockKind::Figure | BlockKind::Paragraph => {
            if block.emphasis {
                let _ = writeln!(
                    out,
                    "      <p><emphasis>{}</emphasis></p>",
                    escape_xml(&block.text)
                );
            } else {
                let _ = writeln!(out, "      <p>{}</p>", escape_xml(&block.text));
            }
        }
    }
}

/// Serializes a canonical [`Document`] to FictionBook 2.0 XML bytes.
pub fn write_fb2_bytes(doc: &Document) -> Result<Vec<u8>> {
    if doc.chapters.is_empty() {
        return Err(FormatError::EmptyDocument(
            "cannot write FB2 with zero chapters".into(),
        ));
    }

    let lang = if doc.language.trim().is_empty() {
        "en"
    } else {
        doc.language.as_str()
    };
    let identifier = if doc.identifier.trim().is_empty() {
        "urn:calibre-rs:generated"
    } else {
        doc.identifier.as_str()
    };
    let cover = cover_id_and_mime(doc);

    let mut out = String::new();
    out.push_str(
        r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">
  <description>
    <title-info>
      <genre>unclassified</genre>
"#,
    );
    for author in &doc.authors {
        write_author_xml(&mut out, author);
    }
    let _ = writeln!(
        out,
        "      <book-title>{}</book-title>",
        escape_xml(&doc.title)
    );
    if let Some((cover_id, _, _)) = cover {
        let _ = writeln!(
            out,
            "      <coverpage><image l:href=\"#{}\"/></coverpage>",
            escape_xml(cover_id)
        );
    }
    let _ = writeln!(out, "      <lang>{}</lang>", escape_xml(lang));
    out.push_str("    </title-info>\n");
    out.push_str("    <document-info>\n");
    out.push_str("      <program-used>calibre-rs</program-used>\n");
    let _ = writeln!(out, "      <id>{}</id>", escape_xml(identifier));
    out.push_str("    </document-info>\n");
    out.push_str("  </description>\n");

    let mut notes: Vec<String> = Vec::new();
    out.push_str("  <body>\n");
    for ch in &doc.chapters {
        out.push_str("    <section>\n");
        let title = ch.title.trim();
        if !title.is_empty() {
            let _ = writeln!(
                out,
                "      <title><p>{}</p></title>",
                escape_xml(title)
            );
        }
        let skip_first_heading = !title.is_empty()
            && ch
                .blocks
                .first()
                .is_some_and(|b| b.kind == BlockKind::Heading && b.text.trim() == title);
        let start_idx = usize::from(skip_first_heading);
        for block in &ch.blocks[start_idx..] {
            write_block_fb2(&mut out, block, &mut notes);
        }
        out.push_str("    </section>\n");
    }
    out.push_str("  </body>\n");

    if !notes.is_empty() {
        out.push_str("  <body name=\"notes\">\n");
        out.push_str("    <title><p>Notes</p></title>\n");
        for (idx, note) in notes.iter().enumerate() {
            let num = idx + 1;
            let _ = writeln!(out, "    <section id=\"note-{num}\">");
            let _ = writeln!(out, "      <p>{}</p>", escape_xml(note));
            out.push_str("    </section>\n");
        }
        out.push_str("  </body>\n");
    }

    if let Some((cover_id, mime, bytes)) = cover {
        let _ = writeln!(
            out,
            "  <binary id=\"{}\" content-type=\"{}\">\n{}  </binary>",
            escape_xml(cover_id),
            escape_xml(mime),
            encode_base64_wrapped(bytes)
        );
    }

    out.push_str("</FictionBook>\n");
    Ok(out.into_bytes())
}

/// Writes a canonical [`Document`] to an FB2 file on disk.
pub fn write_fb2_file(doc: &Document, path: &Path) -> Result<()> {
    let bytes = write_fb2_bytes(doc)?;
    std::fs::write(path, bytes)?;
    Ok(())
}
