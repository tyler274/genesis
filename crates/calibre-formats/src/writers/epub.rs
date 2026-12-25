//! Pure-Rust EPUB 3 writer (uncompressed `mimetype` first, `META-INF/container.xml`,
//! `OEBPS/package.opf`, `OEBPS/nav.xhtml`, and XHTML5/MathML chapter files).

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use std::path::Path;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::error::{FormatError, Result};
use crate::ir::{Block, BlockKind, Chapter, Document};
use crate::markup::escape_xml;

const DEFAULT_MODIFIED: &str = "2026-01-01T00:00:00Z";

fn render_block_html(block: &Block) -> String {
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
        BlockKind::Heading => format!("<h1{id_attr}{lang_attr}>{}</h1>", escape_xml(&block.text)),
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
        BlockKind::Note => {
            format!(
                "<aside{id_attr}{lang_attr} role=\"doc-footnote\"><p>{}</p></aside>",
                escape_xml(&block.text)
            )
        }
        BlockKind::Caption => {
            format!(
                "<figcaption{id_attr}{lang_attr}>{}</figcaption>",
                escape_xml(&block.text)
            )
        }
        BlockKind::Proof => {
            format!(
                "<section{id_attr}{lang_attr} class=\"proof\"><p>{}</p></section>",
                escape_xml(&block.text)
            )
        }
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
        BlockKind::Figure => {
            format!(
                "<figure{id_attr}{lang_attr}><figcaption>{}</figcaption></figure>",
                escape_xml(&block.text)
            )
        }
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
            let inner = if block.emphasis {
                format!("<em>{}</em>", escape_xml(&block.text))
            } else {
                escape_xml(&block.text)
            };
            inner.to_string()
        }
    }
}

fn render_chapter_xhtml(chapter: &Chapter, language: &str) -> String {
    let mut body = String::new();
    let mut open_p = false;

    for block in &chapter.blocks {
        let is_inline = matches!(block.kind, BlockKind::Paragraph | BlockKind::Reference | BlockKind::Equation);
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
            body.push_str(&render_block_html(block));
        } else {
            if open_p {
                body.push_str("</p>\n");
                open_p = false;
            }
            body.push_str(&render_block_html(block));
            body.push('\n');
        }
    }
    if open_p {
        body.push_str("</p>\n");
    }

    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="{lang}" lang="{lang}">
<head>
  <meta charset="utf-8"/>
  <title>{title}</title>
</head>
<body>
{body}</body>
</html>
"#,
        lang = escape_xml(language),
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
        lang = escape_xml(&doc.language),
        items = items,
    )
}

fn render_opf(doc: &Document) -> String {
    let identifier = if doc.identifier.is_empty() {
        "urn:calibre-rs:generated"
    } else {
        doc.identifier.as_str()
    };
    let mut creators = String::new();
    for author in &doc.authors {
        let _ = writeln!(creators, "    <dc:creator>{}</dc:creator>", escape_xml(author));
    }

    let mut manifest = String::from(
        "    <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n",
    );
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
{creators}    <meta property="dcterms:modified">{DEFAULT_MODIFIED}</meta>
  </metadata>
  <manifest>
{manifest}  </manifest>
  <spine>
{spine}  </spine>
</package>
"#,
        id = escape_xml(identifier),
        title = escape_xml(&doc.title),
        lang = escape_xml(&doc.language),
        creators = creators,
        manifest = manifest,
        spine = spine,
    )
}

/// Serializes a canonical [`Document`] into a valid EPUB 3 ZIP archive in memory.
pub fn write_epub_bytes(doc: &Document) -> Result<Vec<u8>> {
    if doc.chapters.is_empty() {
        return Err(FormatError::EmptyDocument(
            "cannot write EPUB 3 with zero chapters".into(),
        ));
    }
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

        let opf = render_opf(doc);
        zip.start_file("OEBPS/package.opf", deflated)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        zip.write_all(opf.as_bytes())?;

        let nav = render_nav_xhtml(doc);
        zip.start_file("OEBPS/nav.xhtml", deflated)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        zip.write_all(nav.as_bytes())?;

        for (idx, ch) in doc.chapters.iter().enumerate() {
            let path = format!("OEBPS/chapter-{:04}.xhtml", idx + 1);
            let xhtml = render_chapter_xhtml(ch, &doc.language);
            zip.start_file(path, deflated)
                .map_err(|e| FormatError::Zip(e.to_string()))?;
            zip.write_all(xhtml.as_bytes())?;
        }

        zip.finish().map_err(|e| FormatError::Zip(e.to_string()))?;
    }
    Ok(cursor.into_inner())
}

/// Writes a canonical [`Document`] as an EPUB 3 file on disk.
pub fn write_epub_file(doc: &Document, path: &Path) -> Result<()> {
    let bytes = write_epub_bytes(doc)?;
    std::fs::write(path, bytes)?;
    Ok(())
}
