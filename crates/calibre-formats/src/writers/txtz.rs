//! Pure-Rust Calibre TXTZ writer (ZIP containing `index.txt`, `metadata.opf`,
//! and optional `cover.jpg`/`cover.png`).

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use std::path::Path;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::error::{FormatError, Result};
use crate::ir::Document;
use crate::markup::escape_xml;
use crate::writers::text::write_text;

fn cover_filename(mime: &str) -> &'static str {
    if mime.to_ascii_lowercase().contains("png") {
        "cover.png"
    } else {
        "cover.jpg"
    }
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
        "    <item id=\"index\" href=\"index.txt\" media-type=\"text/plain\"/>\n",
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

/// Serializes a canonical [`Document`] into a Calibre TXTZ archive (`.txtz`) in memory.
pub fn write_txtz_bytes(doc: &Document) -> Result<Vec<u8>> {
    if doc.chapters.is_empty() {
        return Err(FormatError::EmptyDocument(
            "cannot write TXTZ with zero chapters".into(),
        ));
    }
    let cover_meta = doc
        .cover_image
        .as_ref()
        .map(|(mime, _)| (cover_filename(mime), mime.as_str()));
    let index_txt = write_text(doc);
    let opf = render_metadata_opf(doc, cover_meta);

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        zip.start_file("index.txt", deflated)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        zip.write_all(index_txt.as_bytes())?;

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

/// Writes a canonical [`Document`] as a TXTZ archive on disk.
pub fn write_txtz_file(doc: &Document, path: &Path) -> Result<()> {
    let bytes = write_txtz_bytes(doc)?;
    std::fs::write(path, bytes)?;
    Ok(())
}
