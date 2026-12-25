//! Pure-Rust Kobo EPUB (`.kepub` / `.kepub.epub`) writer.
//!
//! Emits a compliant EPUB 3 archive (uncompressed `mimetype` first, `META-INF/container.xml`,
//! `OEBPS/package.opf`, `OEBPS/nav.xhtml`, `OEBPS/kobo.css`, optional cover image) with
//! Kobo-specific `<div id="book-columns"><div id="book-inner">` wrappers and
//! `<span class="koboSpan" id="kobo.{section}.{span}">` spans for reading-progress and
//! annotation fidelity on Kobo devices.

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use std::path::Path;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::error::{FormatError, Result};
use crate::ir::{Block, BlockKind, Chapter, Document};
use crate::markup::escape_xml;

const DEFAULT_MODIFIED: &str = "2026-01-01T00:00:00Z";

const KOBO_CSS: &str = r#"#book-columns, #book-inner {
  display: block;
}
span.koboSpan {
  display: inline;
}
hr.scene-break {
  border: none;
  text-align: center;
  margin: 1.5em 0;
}
hr.scene-break::after {
  content: "* * *";
  letter-spacing: 0.4em;
}
aside[role="doc-footnote"] {
  font-size: 0.9em;
  border-left: 2px solid #aaa;
  padding-left: 0.75em;
  margin: 0.75em 0;
}
table {
  border-collapse: collapse;
  margin: 1em 0;
}
td {
  border: 1px solid #ccc;
  padding: 0.35em 0.6em;
}
"#;

fn cover_filename(mime: &str) -> &'static str {
    if mime.to_ascii_lowercase().contains("png") {
        "cover.png"
    } else {
        "cover.jpg"
    }
}

fn kobo_span(section_idx: usize, span_idx: &mut usize, inner_escaped: &str) -> String {
    *span_idx += 1;
    format!(
        "<span class=\"koboSpan\" id=\"kobo.{section_idx}.{span_idx}\">{inner_escaped}</span>"
    )
}

fn render_block_kepub(block: &Block, section_idx: usize, span_idx: &mut usize) -> String {
    let id_attr = block
        .location
        .split_once('#')
        .map(|(_, frag)| format!(" id=\"{}\"", escape_xml(frag)))
        .unwrap_or_default();
    let lang_attr = if !block.language.is_empty() && block.language != "en" {
        format!(" xml:lang=\"{}\"", escape_xml(&block.language))
    } else {
        String::new()
    };

    match block.kind {
        BlockKind::Heading => {
            let inner = kobo_span(section_idx, span_idx, &escape_xml(&block.text));
            format!("<h1{id_attr}{lang_attr}>{inner}</h1>")
        }
        BlockKind::SceneBreak => "<hr class=\"scene-break\"/>".to_string(),
        BlockKind::Equation => {
            if !block.mathml.is_empty() {
                block.mathml.clone()
            } else if !block.tex.is_empty() {
                let inner = kobo_span(section_idx, span_idx, &escape_xml(&block.text));
                format!("<span{id_attr} data-tex=\"{}\">{inner}</span>", escape_xml(&block.tex))
            } else {
                let inner = kobo_span(section_idx, span_idx, &escape_xml(&block.text));
                format!("<span{id_attr} role=\"math\">{inner}</span>")
            }
        }
        BlockKind::Note => {
            let inner = kobo_span(section_idx, span_idx, &escape_xml(&block.text));
            format!("<aside{id_attr}{lang_attr} role=\"doc-footnote\"><p>{inner}</p></aside>")
        }
        BlockKind::Caption => {
            let inner = kobo_span(section_idx, span_idx, &escape_xml(&block.text));
            format!("<figcaption{id_attr}{lang_attr}>{inner}</figcaption>")
        }
        BlockKind::Proof => {
            let inner = kobo_span(section_idx, span_idx, &escape_xml(&block.text));
            format!("<section{id_attr}{lang_attr} class=\"proof\"><p>{inner}</p></section>")
        }
        BlockKind::Table => {
            let mut out = format!("<table{id_attr}{lang_attr}>");
            for row in block.text.split("; ") {
                out.push_str("<tr>");
                for cell in row.split(" | ") {
                    let inner = kobo_span(section_idx, span_idx, &escape_xml(cell));
                    let _ = write!(out, "<td>{inner}</td>");
                }
                out.push_str("</tr>");
            }
            out.push_str("</table>");
            out
        }
        BlockKind::Figure => {
            let inner = kobo_span(section_idx, span_idx, &escape_xml(&block.text));
            format!("<figure{id_attr}{lang_attr}><figcaption>{inner}</figcaption></figure>")
        }
        BlockKind::Reference => {
            let href = if block.href.is_empty() {
                "#"
            } else {
                block.href.as_str()
            };
            let text_escaped = escape_xml(&block.text);
            let span = kobo_span(section_idx, span_idx, &text_escaped);
            let inner = if block.emphasis {
                format!("<em>{span}</em>")
            } else {
                span
            };
            format!("<a{id_attr}{lang_attr} href=\"{}\">{inner}</a>", escape_xml(href))
        }
        BlockKind::Paragraph => {
            let span = kobo_span(section_idx, span_idx, &escape_xml(&block.text));
            if block.emphasis {
                format!("<em>{span}</em>")
            } else {
                span
            }
        }
    }
}

fn render_chapter_xhtml(chapter: &Chapter, language: &str, section_idx: usize) -> String {
    let mut body = String::new();
    let mut span_idx = 0usize;
    let mut open_p = false;

    for block in &chapter.blocks {
        let is_inline = matches!(
            block.kind,
            BlockKind::Paragraph | BlockKind::Reference | BlockKind::Equation
        );
        let starts_para = block.separator.contains('\n') || !open_p;

        if is_inline {
            if starts_para && open_p {
                body.push_str("</p>\n");
                open_p = false;
            }
            if !open_p {
                body.push_str("<p>");
                open_p = true;
            } else if block.separator.contains(' ') {
                body.push(' ');
            }
            body.push_str(&render_block_kepub(block, section_idx, &mut span_idx));
        } else {
            if open_p {
                body.push_str("</p>\n");
                open_p = false;
            }
            body.push_str(&render_block_kepub(block, section_idx, &mut span_idx));
            body.push('\n');
        }
    }
    if open_p {
        body.push_str("</p>\n");
    }

    let lang = if language.trim().is_empty() {
        "en"
    } else {
        language
    };

    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="{lang}" lang="{lang}">
<head>
  <meta charset="utf-8"/>
  <title>{title}</title>
  <link rel="stylesheet" type="text/css" href="kobo.css"/>
</head>
<body>
<div id="book-columns">
<div id="book-inner">
{body}</div>
</div>
</body>
</html>
"#,
        lang = escape_xml(lang),
        title = escape_xml(&chapter.title),
        body = body,
    )
}

fn render_nav_xhtml(doc: &Document) -> String {
    let mut items = String::new();
    for (idx, ch) in doc.chapters.iter().enumerate() {
        let filename = format!("chapter-{:04}.xhtml", idx + 1);
        let _ = writeln!(
            items,
            "      <li><a href=\"{filename}\">{}</a></li>",
            escape_xml(&ch.title)
        );
    }
    let lang = if doc.language.trim().is_empty() {
        "en"
    } else {
        doc.language.as_str()
    };
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="{lang}" lang="{lang}">
<head>
  <meta charset="utf-8"/>
  <title>Table of Contents</title>
</head>
<body>
  <nav epub:type="toc" id="toc">
    <h1>Contents</h1>
    <ol>
{items}    </ol>
  </nav>
</body>
</html>
"#,
        lang = escape_xml(lang),
        items = items,
    )
}

fn render_opf(doc: &Document, cover_meta: Option<(&str, &str)>) -> String {
    let identifier = if doc.identifier.trim().is_empty() {
        "urn:calibre-rs:generated"
    } else {
        doc.identifier.as_str()
    };
    let lang = if doc.language.trim().is_empty() {
        "en"
    } else {
        doc.language.as_str()
    };
    let mut creators = String::new();
    for author in &doc.authors {
        let _ = writeln!(
            creators,
            "    <dc:creator>{}</dc:creator>",
            escape_xml(author)
        );
    }

    let mut manifest = String::from(
        "    <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n    <item id=\"css\" href=\"kobo.css\" media-type=\"text/css\"/>\n",
    );
    let mut cover_tag = String::new();
    if let Some((name, mime)) = cover_meta {
        let _ = writeln!(
            manifest,
            "    <item id=\"cover\" href=\"{}\" media-type=\"{}\" properties=\"cover-image\"/>",
            escape_xml(name),
            escape_xml(mime)
        );
        cover_tag.push_str("    <meta name=\"cover\" content=\"cover\"/>\n");
    }

    let mut spine = String::new();
    for (idx, ch) in doc.chapters.iter().enumerate() {
        let id = format!("ch{}", idx + 1);
        let href = format!("chapter-{:04}.xhtml", idx + 1);
        let has_mathml = ch.blocks.iter().any(|b| !b.mathml.is_empty());
        let props = if has_mathml {
            " properties=\"mathml\""
        } else {
            ""
        };
        let _ = writeln!(
            manifest,
            "    <item id=\"{id}\" href=\"{href}\" media-type=\"application/xhtml+xml\"{props}/>"
        );
        let _ = writeln!(spine, "    <itemref idref=\"{id}\"/>");
    }

    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="pub-id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="pub-id">{id}</dc:identifier>
    <dc:title>{title}</dc:title>
    <dc:language>{lang}</dc:language>
{creators}{cover_tag}    <meta property="dcterms:modified">{DEFAULT_MODIFIED}</meta>
  </metadata>
  <manifest>
{manifest}  </manifest>
  <spine>
{spine}  </spine>
</package>
"#,
        id = escape_xml(identifier),
        title = escape_xml(&doc.title),
        lang = escape_xml(lang),
        creators = creators,
        cover_tag = cover_tag,
        manifest = manifest,
        spine = spine,
    )
}

/// Serializes a canonical [`Document`] into a Kobo EPUB (`.kepub`) archive in memory.
pub fn write_kepub_bytes(doc: &Document) -> Result<Vec<u8>> {
    if doc.chapters.is_empty() {
        return Err(FormatError::EmptyDocument(
            "cannot write KEPUB with zero chapters".into(),
        ));
    }
    let cover_meta = doc
        .cover_image
        .as_ref()
        .map(|(mime, _)| (cover_filename(mime), mime.as_str()));

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        // EPUB spec requires `mimetype` first and uncompressed.
        zip.start_file("mimetype", stored)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        zip.write_all(b"application/epub+zip")?;

        let container = r#"<?xml version="1.0" encoding="utf-8"?>
<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
  <rootfiles>
    <rootfile full-path="OEBPS/package.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>
"#;
        zip.start_file("META-INF/container.xml", deflated)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        zip.write_all(container.as_bytes())?;

        let opf = render_opf(doc, cover_meta);
        zip.start_file("OEBPS/package.opf", deflated)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        zip.write_all(opf.as_bytes())?;

        let nav = render_nav_xhtml(doc);
        zip.start_file("OEBPS/nav.xhtml", deflated)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        zip.write_all(nav.as_bytes())?;

        zip.start_file("OEBPS/kobo.css", deflated)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        zip.write_all(KOBO_CSS.as_bytes())?;

        if let (Some((name, _)), Some((_, bytes))) = (cover_meta, doc.cover_image.as_ref()) {
            let path = format!("OEBPS/{name}");
            zip.start_file(path, deflated)
                .map_err(|e| FormatError::Zip(e.to_string()))?;
            zip.write_all(bytes)?;
        }

        for (idx, ch) in doc.chapters.iter().enumerate() {
            let path = format!("OEBPS/chapter-{:04}.xhtml", idx + 1);
            let xhtml = render_chapter_xhtml(ch, &doc.language, idx + 1);
            zip.start_file(path, deflated)
                .map_err(|e| FormatError::Zip(e.to_string()))?;
            zip.write_all(xhtml.as_bytes())?;
        }

        zip.finish().map_err(|e| FormatError::Zip(e.to_string()))?;
    }
    Ok(cursor.into_inner())
}

/// Writes a canonical [`Document`] as a Kobo EPUB (`.kepub`) file on disk.
pub fn write_kepub_file(doc: &Document, path: &Path) -> Result<()> {
    let bytes = write_kepub_bytes(doc)?;
    std::fs::write(path, bytes)?;
    Ok(())
}
