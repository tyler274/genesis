//! Export a Calibre library into clean folders for Plex, Jellyfin, Emby,
//! Audiobookshelf, Kavita, and Komga (`book.nfo`, `desc.txt`, `metadata.json`,
//! `cover.jpg`, and hardlinked/copied format files).

use std::fs;
use std::path::{Path, PathBuf};

use genesis_db::{BookRecord, Library};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{MediaServerError, MediaServerKind, xml_escape};

/// Summary returned by [`export_for_media_server`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NfoExportReport {
    pub books_exported: usize,
    pub files_exported: usize,
    pub covers_copied: usize,
    pub nfo_written: usize,
    pub desc_written: usize,
    pub abs_metadata_written: usize,
    pub output_dir: PathBuf,
    pub errors: Vec<String>,
}

/// Export all books from `lib` into `out_dir` structured as
/// `Author/Title/` (or `Author/Series/Title/` when a series is set).
///
/// Writes:
/// - hardlinked (or copied) book/audio format files
/// - `cover.jpg` (if present in the Calibre book folder)
/// - Kodi/Jellyfin/Emby XML `book.nfo`
/// - plain-text `desc.txt`
/// - Audiobookshelf `metadata.json`
pub async fn export_for_media_server(
    lib: &Library,
    out_dir: &Path,
    _kind: MediaServerKind,
) -> Result<NfoExportReport, MediaServerError> {
    fs::create_dir_all(out_dir)?;
    let books = lib.list_books().await?;

    let mut report = NfoExportReport {
        books_exported: 0,
        files_exported: 0,
        covers_copied: 0,
        nfo_written: 0,
        desc_written: 0,
        abs_metadata_written: 0,
        output_dir: out_dir.to_path_buf(),
        errors: Vec::new(),
    };

    for book in &books {
        let author_dir = sanitize_segment(
            book.authors
                .first()
                .map(String::as_str)
                .unwrap_or("Unknown"),
        );
        let title_dir = sanitize_segment(&book.title);
        let dest_dir = if let Some(ref series) = book.series
            && !series.trim().is_empty()
        {
            out_dir
                .join(&author_dir)
                .join(sanitize_segment(series))
                .join(&title_dir)
        } else {
            out_dir.join(&author_dir).join(&title_dir)
        };
        fs::create_dir_all(&dest_dir)?;

        // Export book/audio formats (hardlink preferred, copy fallback).
        for fmt in &book.formats {
            if !fmt.path.is_file() {
                continue;
            }
            let Some(file_name) = fmt.path.file_name() else {
                continue;
            };
            let dst = dest_dir.join(file_name);
            if let Err(err) = link_or_copy(&fmt.path, &dst) {
                report.errors.push(format!(
                    "book {} format {}: {err}",
                    book.id,
                    fmt.format
                ));
            } else {
                report.files_exported += 1;
            }
        }

        // Copy cover.jpg if present.
        let src_cover = lib.root().join(&book.path).join("cover.jpg");
        if src_cover.is_file() {
            let dst_cover = dest_dir.join("cover.jpg");
            if let Err(err) = link_or_copy(&src_cover, &dst_cover) {
                report
                    .errors
                    .push(format!("book {} cover.jpg: {err}", book.id));
            } else {
                report.covers_copied += 1;
            }
        }

        // Kodi/Jellyfin/Emby XML book.nfo
        let nfo_xml = render_book_nfo(book);
        fs::write(dest_dir.join("book.nfo"), nfo_xml)?;
        report.nfo_written += 1;

        // Plain-text desc.txt
        let desc = book
            .comments
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(strip_simple_html)
            .unwrap_or_else(|| {
                let authors = if book.authors.is_empty() {
                    "Unknown".to_string()
                } else {
                    book.authors.join(", ")
                };
                format!("{} by {}", book.title, authors)
            });
        fs::write(dest_dir.join("desc.txt"), desc)?;
        report.desc_written += 1;

        // Audiobookshelf metadata.json
        let abs_meta = render_abs_metadata(book);
        fs::write(
            dest_dir.join("metadata.json"),
            serde_json::to_vec_pretty(&abs_meta)?,
        )?;
        report.abs_metadata_written += 1;

        report.books_exported += 1;
    }

    Ok(report)
}

fn link_or_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    if dst.exists() {
        fs::remove_file(dst)?;
    }
    if fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst)?;
    Ok(())
}

fn sanitize_segment(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => '_',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "Unknown".to_string()
    } else {
        trimmed.chars().take(120).collect()
    }
}

fn strip_simple_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                if !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_year(pubdate: Option<&str>) -> Option<String> {
    let raw = pubdate?.trim();
    if raw.len() >= 4 && raw[..4].chars().all(|c| c.is_ascii_digit()) {
        let year = &raw[..4];
        if year != "0101" {
            return Some(year.to_string());
        }
    }
    None
}

fn render_book_nfo(book: &BookRecord) -> String {
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<book>\n");
    xml.push_str(&format!("  <title>{}</title>\n", xml_escape(&book.title)));
    if let Some(ref sort) = book.sort
        && !sort.trim().is_empty()
    {
        xml.push_str(&format!("  <sorttitle>{}</sorttitle>\n", xml_escape(sort)));
    }
    for author in &book.authors {
        xml.push_str(&format!("  <author>{}</author>\n", xml_escape(author)));
    }
    if let Some(ref series) = book.series
        && !series.trim().is_empty()
    {
        xml.push_str(&format!("  <series>{}</series>\n", xml_escape(series)));
        xml.push_str(&format!("  <series_index>{}</series_index>\n", book.series_index));
    }
    if let Some(ref comments) = book.comments
        && !comments.trim().is_empty()
    {
        xml.push_str(&format!(
            "  <plot>{}</plot>\n",
            xml_escape(&strip_simple_html(comments))
        ));
    }
    if let Some(ref publisher) = book.publisher
        && !publisher.trim().is_empty()
    {
        xml.push_str(&format!(
            "  <publisher>{}</publisher>\n",
            xml_escape(publisher)
        ));
    }
    if let Some(year) = extract_year(book.pubdate.as_deref()) {
        xml.push_str(&format!("  <year>{}</year>\n", xml_escape(&year)));
    }
    if let Some(ref pubdate) = book.pubdate
        && !pubdate.trim().is_empty()
        && let Some(date_part) = pubdate.split(['T', ' ']).next()
    {
        xml.push_str(&format!(
            "  <releasedate>{}</releasedate>\n",
            xml_escape(date_part)
        ));
    }
    if let Some(rating) = book.rating {
        xml.push_str(&format!("  <rating>{rating}</rating>\n"));
    }
    for tag in &book.tags {
        xml.push_str(&format!("  <genre>{}</genre>\n", xml_escape(tag)));
        xml.push_str(&format!("  <tag>{}</tag>\n", xml_escape(tag)));
    }
    for lang in &book.languages {
        xml.push_str(&format!(
            "  <language>{}</language>\n",
            xml_escape(lang)
        ));
    }
    xml.push_str(&format!(
        "  <uniqueid type=\"calibre\" default=\"true\">{}</uniqueid>\n",
        book.id
    ));
    if let Some(isbn) = book
        .identifiers
        .get("isbn")
        .or_else(|| book.identifiers.get("ISBN"))
    {
        xml.push_str(&format!("  <isbn>{}</isbn>\n", xml_escape(isbn)));
        xml.push_str(&format!(
            "  <uniqueid type=\"isbn\">{}</uniqueid>\n",
            xml_escape(isbn)
        ));
    }
    xml.push_str("</book>\n");
    xml
}

fn render_abs_metadata(book: &BookRecord) -> serde_json::Value {
    let series_entries = match book.series.as_deref() {
        Some(s) if !s.trim().is_empty() => vec![format!("{} #{}", s.trim(), book.series_index)],
        _ => Vec::new(),
    };
    let isbn = book
        .identifiers
        .get("isbn")
        .or_else(|| book.identifiers.get("ISBN"))
        .cloned();
    let asin = book
        .identifiers
        .get("asin")
        .or_else(|| book.identifiers.get("ASIN"))
        .cloned();
    let description = book
        .comments
        .as_deref()
        .map(strip_simple_html)
        .filter(|s| !s.is_empty());
    let published_year = extract_year(book.pubdate.as_deref());
    let published_date = book
        .pubdate
        .as_deref()
        .and_then(|s| s.split(['T', ' ']).next())
        .filter(|s| !s.is_empty() && !s.starts_with("0101"))
        .map(ToString::to_string);
    let language = book.languages.first().cloned();

    json!({
        "tags": book.tags,
        "chapters": [],
        "title": book.title,
        "subtitle": null,
        "authors": book.authors,
        "narrators": [],
        "series": series_entries,
        "genres": book.tags,
        "publishedYear": published_year,
        "publishedDate": published_date,
        "publisher": book.publisher,
        "description": description,
        "isbn": isbn,
        "asin": asin,
        "language": language,
        "explicit": false,
        "abridged": false
    })
}
