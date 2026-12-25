//! Atomic `metadata.opf` sidecar writer compatible with Calibre 9.x.

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use crate::error::Result;
use crate::library::BookRecord;
use crate::text::author_to_author_sort;

/// Escape XML text content.
fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Render a Calibre-compatible `metadata.opf` XML document for `book`.
pub fn render_metadata_opf(book: &BookRecord) -> String {
    let mut xml = String::new();
    xml.push_str("<?xml version='1.0' encoding='utf-8'?>\n");
    xml.push_str("<package xmlns=\"http://www.idpf.org/2007/opf\" unique-identifier=\"uuid_id\" version=\"2.0\">\n");
    xml.push_str("    <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:opf=\"http://www.idpf.org/2007/opf\">\n");

    xml.push_str(&format!(
        "        <dc:identifier opf:scheme=\"calibre\" id=\"calibre_id\">{}</dc:identifier>\n",
        book.id
    ));
    if let Some(uuid) = &book.uuid {
        xml.push_str(&format!(
            "        <dc:identifier opf:scheme=\"uuid\" id=\"uuid_id\">{}</dc:identifier>\n",
            escape_xml(uuid)
        ));
    } else {
        xml.push_str(&format!(
            "        <dc:identifier opf:scheme=\"uuid\" id=\"uuid_id\">calibre-{}</dc:identifier>\n",
            book.id
        ));
    }

    xml.push_str(&format!(
        "        <dc:title>{}</dc:title>\n",
        escape_xml(&book.title)
    ));

    if book.authors.is_empty() {
        xml.push_str("        <dc:creator opf:file-as=\"Unknown\" opf:role=\"aut\">Unknown</dc:creator>\n");
    } else {
        for author in &book.authors {
            let file_as = author_to_author_sort(author);
            xml.push_str(&format!(
                "        <dc:creator opf:file-as=\"{}\" opf:role=\"aut\">{}</dc:creator>\n",
                escape_xml(&file_as),
                escape_xml(author)
            ));
        }
    }

    xml.push_str("        <dc:contributor opf:file-as=\"calibre\" opf:role=\"bkp\">calibre-rs</dc:contributor>\n");

    if let Some(pubdate) = &book.pubdate {
        xml.push_str(&format!(
            "        <dc:date>{}</dc:date>\n",
            escape_xml(pubdate)
        ));
    }

    if let Some(comments) = &book.comments
        && !comments.is_empty() {
            xml.push_str(&format!(
                "        <dc:description>{}</dc:description>\n",
                escape_xml(comments)
            ));
        }

    if let Some(publisher) = &book.publisher
        && !publisher.is_empty() {
            xml.push_str(&format!(
                "        <dc:publisher>{}</dc:publisher>\n",
                escape_xml(publisher)
            ));
        }

    for (id_type, val) in &book.identifiers {
        xml.push_str(&format!(
            "        <dc:identifier opf:scheme=\"{}\">{}</dc:identifier>\n",
            escape_xml(id_type),
            escape_xml(val)
        ));
    }

    if book.languages.is_empty() {
        xml.push_str("        <dc:language>en</dc:language>\n");
    } else {
        for lang in &book.languages {
            if !lang.is_empty() {
                xml.push_str(&format!(
                    "        <dc:language>{}</dc:language>\n",
                    escape_xml(lang)
                ));
            }
        }
    }

    for tag in &book.tags {
        xml.push_str(&format!(
            "        <dc:subject>{}</dc:subject>\n",
            escape_xml(tag)
        ));
    }

    if let Some(series) = &book.series
        && !series.is_empty() {
            xml.push_str(&format!(
                "        <meta name=\"calibre:series\" content=\"{}\"/>\n",
                escape_xml(series)
            ));
            xml.push_str(&format!(
                "        <meta name=\"calibre:series_index\" content=\"{}\"/>\n",
                book.series_index
            ));
        }

    if let Some(timestamp) = &book.timestamp {
        xml.push_str(&format!(
            "        <meta name=\"calibre:timestamp\" content=\"{}\"/>\n",
            escape_xml(timestamp)
        ));
    }

    if let Some(rating) = book.rating {
        xml.push_str(&format!(
            "        <meta name=\"calibre:rating\" content=\"{rating}\"/>\n"
        ));
    }

    if let Some(sort) = &book.sort {
        xml.push_str(&format!(
            "        <meta name=\"calibre:title_sort\" content=\"{}\"/>\n",
            escape_xml(sort)
        ));
    }

    xml.push_str("    </metadata>\n");
    xml.push_str("    <guide/>\n");
    xml.push_str("</package>\n");
    xml
}

/// Atomically write `metadata.opf` into `book_dir` (write temp file, sync, rename).
pub fn write_opf_atomic(book_dir: &Path, book: &BookRecord) -> Result<std::path::PathBuf> {
    fs::create_dir_all(book_dir)?;
    let target = book_dir.join("metadata.opf");
    let tmp = book_dir.join(format!(".metadata.opf.{}.tmp", uuid::Uuid::new_v4()));
    let content = render_metadata_opf(book);
    {
        let mut f = File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, &target)?;
    Ok(target)
}
