//! Pure-Rust HTMLZ writer (ZIP containing `index.html`, `style.css`, `metadata.opf`,
//! and optional `cover.jpg`/`cover.png`).

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use std::path::Path;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::error::{FormatError, Result};
use crate::ir::{Block, BlockKind, Document};
use crate::markup::escape_xml;

const DEFAULT_CSS: &str = r#"body {
  font-family: Georgia, "Times New Roman", serif;
  line-height: 1.55;
  margin: 2rem auto;
  max-width: 42rem;
  padding: 0 1rem;
  color: #1a1a1a;
}
h1, h2 {
  line-height: 1.25;
  margin-top: 2rem;
}
hr.scene-break {
  border: none;
  text-align: center;
  margin: 1.5rem 0;
}
hr.scene-break::after {
  content: "* * *";
  letter-spacing: 0.4em;
}
aside[role="doc-footnote"] {
  font-size: 0.9em;
  border-left: 2px solid #bbb;
  padding-left: 0.75rem;
  margin: 0.75rem 0;
}
table {
  border-collapse: collapse;
  margin: 1rem 0;
}
td {
  border: 1px solid #ccc;
  padding: 0.35rem 0.6rem;
}
img.cover {
  display: block;
  max-width: 100%;
  margin: 0 auto 1.5rem auto;
}
"#;

fn cover_filename(mime: &str) -> &'static str {
    if mime.to_ascii_lowercase().contains("png") {
        "cover.png"
    } else {
        "cover.jpg"
    }
}

fn render_block_html(block: &Block) -> String {
    let id_attr = block
        .location
        .split_once('#')
        .map(|(_, frag)| format!(" id=\"{}\"", escape_xml(frag)))
        .unwrap_or_default();
    let lang_attr = if !block.language.is_empty() && block.language != "en" {
        format!(" lang=\"{}\"", escape_xml(&block.language))
    } else {
        String::new()
    };

    match block.kind {
        BlockKind::Heading => format!("<h2{id_attr}{lang_attr}>{}</h2>", escape_xml(&block.text)),
        BlockKind::SceneBreak => "<hr class=\"scene-break\"/>".to_string(),
        BlockKind::Equation => {
            if !block.mathml.is_empty() {
                block.mathml.clone()
            } else if !block.tex.is_empty() {
                format!(
                    "<span{id_attr} data-tex=\"{}\">{}</span>",
                    escape_xml(&block.tex),
                    escape_xml(&block.text)
                )
            } else {
                format!(
                    "<span{id_attr} role=\"math\">{}</span>",
                    escape_xml(&block.text)
                )
            }
        }
        BlockKind::Note => format!(
            "<aside{id_attr}{lang_attr} role=\"doc-footnote\"><p>{}</p></aside>",
            escape_xml(&block.text)
        ),
        BlockKind::Caption => format!(
            "<figcaption{id_attr}{lang_attr}>{}</figcaption>",
            escape_xml(&block.text)
        ),
        BlockKind::Proof => format!(
            "<section{id_attr}{lang_attr} class=\"proof\"><p>{}</p></section>",
            escape_xml(&block.text)
        ),
        BlockKind::Table => {
            let mut out = format!("<table{id_attr}{lang_attr}>");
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
        BlockKind::Figure => format!(
            "<figure{id_attr}{lang_attr}><figcaption>{}</figcaption></figure>",
            escape_xml(&block.text)
        ),
        BlockKind::Reference => {
            let href = if block.href.is_empty() {
                "#"
            } else {
                block.href.as_str()
            };
            let inner = if block.emphasis {
                format!("<em>{}</em>", escape_xml(&block.text))
            } else {
                escape_xml(&block.text)
            };
            format!(
                "<a{id_attr}{lang_attr} href=\"{}\">{inner}</a>",
                escape_xml(href)
            )
        }
        BlockKind::Paragraph => {
            if block.emphasis {
                format!("<em>{}</em>", escape_xml(&block.text))
            } else {
                escape_xml(&block.text)
            }
        }
    }
}

fn render_index_html(doc: &Document, cover_name: Option<&str>) -> String {
    let mut body = String::new();
    if let Some(cover) = cover_name {
        let _ = writeln!(
            body,
            "  <p><img class=\"cover\" src=\"{}\" alt=\"{}\"/></p>",
            escape_xml(cover),
            escape_xml(&doc.title)
        );
    }

    for (idx, ch) in doc.chapters.iter().enumerate() {
        let _ = writeln!(body, "  <section id=\"chapter-{:04}\">", idx + 1);
        let first_is_matching_heading = ch
            .blocks
            .first()
            .is_some_and(|b| b.kind == BlockKind::Heading && b.text.trim() == ch.title.trim());
        if !ch.title.trim().is_empty() && !first_is_matching_heading {
            let _ = writeln!(body, "    <h1>{}</h1>", escape_xml(&ch.title));
        }

        let mut open_p = false;
        for block in &ch.blocks {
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
                    body.push_str("    <p>");
                    open_p = true;
                } else if block.separator.contains(' ') {
                    body.push(' ');
                }
                body.push_str(&render_block_html(block));
            } else {
                if open_p {
                    body.push_str("</p>\n");
                    open_p = false;
                }
                let _ = writeln!(body, "    {}", render_block_html(block));
            }
        }
        if open_p {
            body.push_str("</p>\n");
        }
        body.push_str("  </section>\n");
    }

    let lang = if doc.language.trim().is_empty() {
        "en"
    } else {
        doc.language.as_str()
    };

    format!(
        r#"<!DOCTYPE html>
<html lang="{lang}">
<head>
  <meta charset="utf-8"/>
  <title>{title}</title>
  <link rel="stylesheet" href="style.css"/>
</head>
<body>
{body}</body>
</html>
"#,
        lang = escape_xml(lang),
        title = escape_xml(&doc.title),
        body = body,
    )
}

fn render_metadata_opf(doc: &Document, cover_name: Option<(&str, &str)>) -> String {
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
        "    <item id=\"index\" href=\"index.html\" media-type=\"text/html\"/>\n    <item id=\"style\" href=\"style.css\" media-type=\"text/css\"/>\n",
    );
    let mut cover_meta = String::new();
    if let Some((name, mime)) = cover_name {
        let _ = writeln!(
            manifest,
            "    <item id=\"cover\" href=\"{}\" media-type=\"{}\" properties=\"cover-image\"/>",
            escape_xml(name),
            escape_xml(mime)
        );
        cover_meta.push_str("    <meta name=\"cover\" content=\"cover\"/>\n");
    }

    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="pub-id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="pub-id">{id}</dc:identifier>
    <dc:title>{title}</dc:title>
    <dc:language>{lang}</dc:language>
{creators}{cover_meta}  </metadata>
  <manifest>
{manifest}  </manifest>
  <spine>
    <itemref idref="index"/>
  </spine>
</package>
"#,
        id = escape_xml(identifier),
        title = escape_xml(&doc.title),
        lang = escape_xml(lang),
        creators = creators,
        cover_meta = cover_meta,
        manifest = manifest,
    )
}

/// Serializes a canonical [`Document`] into a Calibre HTMLZ archive (`.htmlz`) in memory.
pub fn write_htmlz_bytes(doc: &Document) -> Result<Vec<u8>> {
    if doc.chapters.is_empty() {
        return Err(FormatError::EmptyDocument(
            "cannot write HTMLZ with zero chapters".into(),
        ));
    }
    let cover_meta = doc
        .cover_image
        .as_ref()
        .map(|(mime, _)| (cover_filename(mime), mime.as_str()));
    let index_html = render_index_html(doc, cover_meta.map(|(n, _)| n));
    let opf = render_metadata_opf(doc, cover_meta);

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        zip.start_file("index.html", deflated)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        zip.write_all(index_html.as_bytes())?;

        zip.start_file("style.css", deflated)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        zip.write_all(DEFAULT_CSS.as_bytes())?;

        zip.start_file("metadata.opf", deflated)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        zip.write_all(opf.as_bytes())?;

        if let (Some((name, _)), Some((_, bytes))) = (cover_meta, doc.cover_image.as_ref()) {
            zip.start_file(name, deflated)
                .map_err(|e| FormatError::Zip(e.to_string()))?;
            zip.write_all(bytes)?;
        }

        zip.finish().map_err(|e| FormatError::Zip(e.to_string()))?;
    }
    Ok(cursor.into_inner())
}

/// Writes a canonical [`Document`] as an HTMLZ archive on disk.
pub fn write_htmlz_file(doc: &Document, path: &Path) -> Result<()> {
    let bytes = write_htmlz_bytes(doc)?;
    std::fs::write(path, bytes)?;
    Ok(())
}
