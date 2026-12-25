//! Pure-Rust Office Open XML (`.docx`) writer generating minimal valid Word archives
//! (`[Content_Types].xml`, `_rels/.rels`, `docProps/core.xml`, `word/document.xml`,
//! `word/styles.xml`, `word/_rels/document.xml.rels`, and optional `word/footnotes.xml`).

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use std::path::Path;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::error::{FormatError, Result};
use crate::ir::{Block, BlockKind, Document};
use crate::markup::escape_xml;

fn render_content_types(has_footnotes: bool) -> String {
    let footnotes_override = if has_footnotes {
        "  <Override PartName=\"/word/footnotes.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml\"/>\n"
    } else {
        ""
    };
    format!(
        r#"<?xml version="1.0" encoding="utf-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
{footnotes_override}</Types>
"#
    )
}

fn render_root_rels() -> &'static str {
    r#"<?xml version="1.0" encoding="utf-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
</Relationships>
"#
}

fn render_document_rels(has_footnotes: bool) -> String {
    let footnotes_rel = if has_footnotes {
        "  <Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes\" Target=\"footnotes.xml\"/>\n"
    } else {
        ""
    };
    format!(
        r#"<?xml version="1.0" encoding="utf-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
{footnotes_rel}</Relationships>
"#
    )
}

fn render_core_xml(doc: &Document) -> String {
    let creator = doc.authors.join(" & ");
    let lang = if doc.language.trim().is_empty() {
        "en"
    } else {
        doc.language.as_str()
    };
    format!(
        r#"<?xml version="1.0" encoding="utf-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/">
  <dc:title>{title}</dc:title>
  <dc:creator>{creator}</dc:creator>
  <dc:language>{lang}</dc:language>
</cp:coreProperties>
"#,
        title = escape_xml(&doc.title),
        creator = escape_xml(&creator),
        lang = escape_xml(lang),
    )
}

fn render_styles_xml() -> &'static str {
    r#"<?xml version="1.0" encoding="utf-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:basedOn w:val="Normal"/>
    <w:rPr><w:b/><w:sz w:val="32"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Caption">
    <w:name w:val="caption"/>
    <w:basedOn w:val="Normal"/>
    <w:rPr><w:i/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="FootnoteText">
    <w:name w:val="footnote text"/>
    <w:basedOn w:val="Normal"/>
    <w:rPr><w:sz w:val="20"/></w:rPr>
  </w:style>
</w:styles>
"#
}

fn write_styled_paragraph(out: &mut String, style: Option<&str>, text: &str, emphasis: bool) {
    out.push_str("    <w:p>");
    if let Some(style_id) = style {
        let _ = write!(
            out,
            "<w:pPr><w:pStyle w:val=\"{}\"/></w:pPr>",
            escape_xml(style_id)
        );
    }
    out.push_str("<w:r>");
    if emphasis {
        out.push_str("<w:rPr><w:i/></w:rPr>");
    }
    let _ = write!(out, "<w:t xml:space=\"preserve\">{}</w:t>", escape_xml(text));
    out.push_str("</w:r></w:p>\n");
}

fn write_block_docx(out: &mut String, block: &Block, footnotes: &mut Vec<String>) {
    match block.kind {
        BlockKind::Heading => write_styled_paragraph(out, Some("Heading1"), &block.text, false),
        BlockKind::Caption => write_styled_paragraph(out, Some("Caption"), &block.text, false),
        BlockKind::SceneBreak => write_styled_paragraph(out, None, "* * *", false),
        BlockKind::Note => {
            footnotes.push(block.text.clone());
            let id = footnotes.len();
            let _ = writeln!(
                out,
                "    <w:p><w:r><w:footnoteReference w:id=\"{id}\"/></w:r></w:p>"
            );
        }
        BlockKind::Equation => {
            let expr = if block.text.trim().is_empty() && !block.tex.trim().is_empty() {
                block.tex.as_str()
            } else {
                block.text.as_str()
            };
            let _ = writeln!(
                out,
                "    <w:p><m:oMath><m:r><m:t>{}</m:t></m:r></m:oMath></w:p>",
                escape_xml(expr)
            );
        }
        BlockKind::Table => {
            out.push_str("    <w:tbl>\n");
            for row in block.text.split("; ") {
                out.push_str("      <w:tr>");
                for cell in row.split(" | ") {
                    let _ = write!(
                        out,
                        "<w:tc><w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p></w:tc>",
                        escape_xml(cell)
                    );
                }
                out.push_str("</w:tr>\n");
            }
            out.push_str("    </w:tbl>\n");
        }
        BlockKind::Paragraph | BlockKind::Proof | BlockKind::Figure | BlockKind::Reference => {
            write_styled_paragraph(out, None, &block.text, block.emphasis);
        }
    }
}

fn render_document_xml(doc: &Document) -> (String, Vec<String>) {
    let mut body = String::new();
    let mut footnotes = Vec::new();

    for ch in &doc.chapters {
        let title = ch.title.trim();
        let first_is_matching_heading = !title.is_empty()
            && ch
                .blocks
                .first()
                .is_some_and(|b| b.kind == BlockKind::Heading && b.text.trim() == title);
        if !title.is_empty() && !first_is_matching_heading {
            write_styled_paragraph(&mut body, Some("Heading1"), title, false);
        }
        for block in &ch.blocks {
            write_block_docx(&mut body, block, &mut footnotes);
        }
    }

    let xml = format!(
        r#"<?xml version="1.0" encoding="utf-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <w:body>
{body}    <w:sectPr/>
  </w:body>
</w:document>
"#
    );
    (xml, footnotes)
}

fn render_footnotes_xml(footnotes: &[String]) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="utf-8" standalone="yes"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>
  <w:footnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>
"#,
    );
    for (idx, text) in footnotes.iter().enumerate() {
        let id = idx + 1;
        let _ = writeln!(
            out,
            "  <w:footnote w:id=\"{id}\"><w:p><w:pPr><w:pStyle w:val=\"FootnoteText\"/></w:pPr><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p></w:footnote>",
            escape_xml(text)
        );
    }
    out.push_str("</w:footnotes>\n");
    out
}

/// Serializes a canonical [`Document`] into a valid DOCX archive in memory.
pub fn write_docx_bytes(doc: &Document) -> Result<Vec<u8>> {
    if doc.chapters.is_empty() {
        return Err(FormatError::EmptyDocument(
            "cannot write DOCX with zero chapters".into(),
        ));
    }
    let (document_xml, footnotes) = render_document_xml(doc);
    let has_footnotes = !footnotes.is_empty();

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let entries: Vec<(&str, String)> = vec![
            ("[Content_Types].xml", render_content_types(has_footnotes)),
            ("_rels/.rels", render_root_rels().to_string()),
            (
                "word/_rels/document.xml.rels",
                render_document_rels(has_footnotes),
            ),
            ("docProps/core.xml", render_core_xml(doc)),
            ("word/styles.xml", render_styles_xml().to_string()),
            ("word/document.xml", document_xml),
        ];

        for (name, content) in entries {
            zip.start_file(name, deflated)
                .map_err(|e| FormatError::Zip(e.to_string()))?;
            zip.write_all(content.as_bytes())?;
        }

        if has_footnotes {
            let fn_xml = render_footnotes_xml(&footnotes);
            zip.start_file("word/footnotes.xml", deflated)
                .map_err(|e| FormatError::Zip(e.to_string()))?;
            zip.write_all(fn_xml.as_bytes())?;
        }

        zip.finish().map_err(|e| FormatError::Zip(e.to_string()))?;
    }
    Ok(cursor.into_inner())
}

/// Writes a canonical [`Document`] as a DOCX file on disk.
pub fn write_docx_file(doc: &Document, path: &Path) -> Result<()> {
    let bytes = write_docx_bytes(doc)?;
    std::fs::write(path, bytes)?;
    Ok(())
}
