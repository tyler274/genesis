//! Pure-Rust e-book format parsers.

pub mod cbz;
pub mod comics;
pub mod docx;
pub mod epub;
pub mod fb2;
pub mod mobi;
pub mod pdf;
pub mod text;

use std::path::Path;

use crate::error::{FormatError, Result};
use crate::ir::Document;

pub use comics::{
    ComicArchiveManifest, ComicInfoMetadata, ComicPageEntry, ComicPageMeta, extract_comic_cover,
    extract_comic_page, inspect_comic_archive, parse_comic_info_xml, render_comic_info_xml,
    sniff_image_dimensions,
};
pub use pdf::{OcrHook, OcrRegion};

/// Supported e-book input formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BookFormat {
    Epub,
    Txt,
    Markdown,
    Html,
    Docx,
    Pdf,
    Azw3,
    Mobi,
    Cbz,
    Cbt,
    Cbr,
    Cb7,
    Fb2,
}

impl BookFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Epub => "EPUB",
            Self::Txt => "TXT",
            Self::Markdown => "MD",
            Self::Html => "HTML",
            Self::Docx => "DOCX",
            Self::Pdf => "PDF",
            Self::Azw3 => "AZW3",
            Self::Mobi => "MOBI",
            Self::Cbz => "CBZ",
            Self::Cbt => "CBT",
            Self::Cbr => "CBR",
            Self::Cb7 => "CB7",
            Self::Fb2 => "FB2",
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().trim_start_matches('.') {
            "epub" | "kepub" => Some(Self::Epub),
            "txt" | "text" | "txtz" => Some(Self::Txt),
            "md" | "markdown" => Some(Self::Markdown),
            "html" | "htm" | "xhtml" => Some(Self::Html),
            "docx" | "docm" => Some(Self::Docx),
            "pdf" => Some(Self::Pdf),
            "azw3" | "kf8" => Some(Self::Azw3),
            "mobi" | "azw" | "prc" => Some(Self::Mobi),
            "cbz" => Some(Self::Cbz),
            "cbt" => Some(Self::Cbt),
            "cbr" => Some(Self::Cbr),
            "cb7" => Some(Self::Cb7),
            "fb2" | "fbz" => Some(Self::Fb2),
            _ => None,
        }
    }
}

/// Detects format from file extension and/or leading magic bytes.
pub fn detect_format(path: Option<&Path>, bytes: &[u8]) -> Option<BookFormat> {
    if let Some(ext) = path.and_then(|p| p.extension()).and_then(|e| e.to_str())
        && let Some(fmt) = BookFormat::from_extension(ext) {
            return Some(fmt);
        }
    if bytes.starts_with(b"%PDF-") {
        return Some(BookFormat::Pdf);
    }
    if comics::is_rar_magic(bytes) {
        return Some(BookFormat::Cbr);
    }
    if comics::is_7z_magic(bytes) {
        return Some(BookFormat::Cb7);
    }
    if comics::is_tar_magic(bytes) || comics::is_gzip_magic(bytes) {
        return Some(BookFormat::Cbt);
    }
    if bytes.len() >= 68 && (&bytes[60..68] == b"BOOKMOBI" || &bytes[60..68] == b"TEXTREAD") {
        return Some(BookFormat::Mobi);
    }
    if bytes.starts_with(b"PK\x03\x04") {
        // Distinguish EPUB vs DOCX vs TXTZ vs FB2.ZIP/FBZ vs CBZ via archive entry inspection.
        if let Ok(mut archive) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) {
            if archive.by_name("word/document.xml").is_ok() {
                return Some(BookFormat::Docx);
            }
            if archive.by_name("META-INF/container.xml").is_ok() {
                return Some(BookFormat::Epub);
            }
            if archive.by_name("index.txt").is_ok() {
                return Some(BookFormat::Txt);
            }
            let mut has_fb2 = false;
            let mut has_img = false;
            for i in 0..archive.len() {
                if let Ok(e) = archive.by_index(i) {
                    let n = e.name().to_ascii_lowercase();
                    if n.ends_with(".fb2") {
                        has_fb2 = true;
                        break;
                    }
                    if n.ends_with(".jpg")
                        || n.ends_with(".jpeg")
                        || n.ends_with(".png")
                        || n.ends_with(".webp")
                        || n.ends_with(".gif")
                    {
                        has_img = true;
                    }
                }
            }
            if has_fb2 {
                return Some(BookFormat::Fb2);
            }
            if has_img {
                return Some(BookFormat::Cbz);
            }
        }
    }
    let prefix = std::str::from_utf8(&bytes[..bytes.len().min(512)]).ok()?;
    let lower = prefix.to_ascii_lowercase();
    if lower.contains("<fictionbook") {
        return Some(BookFormat::Fb2);
    }
    if lower.contains("<html") || lower.contains("<!doctype html") || lower.contains("<body") {
        return Some(BookFormat::Html);
    }
    Some(BookFormat::Txt)
}

/// Parses raw bytes of the given [`BookFormat`] into a canonical [`Document`].
pub fn parse_bytes(
    bytes: &[u8],
    format: BookFormat,
    source_name: &str,
    ocr_hook: Option<&dyn OcrHook>,
) -> Result<Document> {
    match format {
        BookFormat::Epub => epub::parse_epub_bytes(bytes, source_name),
        BookFormat::Txt => {
            if bytes.starts_with(b"PK\x03\x04") {
                crate::extra_formats::parse_txtz_bytes(bytes, source_name)
            } else {
                text::parse_txt_bytes(bytes, source_name)
            }
        }
        BookFormat::Markdown => text::parse_markdown_bytes(bytes, source_name),
        BookFormat::Html => text::parse_html_bytes(bytes, source_name),
        BookFormat::Docx => docx::parse_docx_bytes(bytes, source_name),
        BookFormat::Pdf => pdf::parse_pdf_bytes(bytes, source_name, ocr_hook),
        BookFormat::Azw3 | BookFormat::Mobi => mobi::parse_mobi_bytes(bytes, source_name),
        BookFormat::Cbz => cbz::parse_cbz_bytes(bytes, source_name, ocr_hook),
        BookFormat::Cbt => comics::parse_cbt_bytes(bytes, source_name, ocr_hook),
        BookFormat::Cbr => comics::parse_cbr_bytes(bytes, source_name, ocr_hook),
        BookFormat::Cb7 => comics::parse_cb7_bytes(bytes, source_name, ocr_hook),
        BookFormat::Fb2 => fb2::parse_fb2_bytes(bytes, source_name),
    }
}

/// Extracts an embedded cover image `(mime_type, bytes)` directly from raw bytes without
/// running a full text parse (supports EPUB, CBZ, CBT, CBR, CB7, MOBI/AZW3, and FB2).
pub fn extract_cover_bytes(bytes: &[u8], format: BookFormat) -> Result<Option<(String, Vec<u8>)>> {
    let cover = match format {
        BookFormat::Epub => epub::extract_epub_cover(bytes),
        BookFormat::Cbz => cbz::extract_cbz_cover(bytes),
        BookFormat::Cbt => comics::extract_cbt_cover(bytes),
        BookFormat::Cbr => comics::extract_cbr_cover(bytes),
        BookFormat::Cb7 => comics::extract_cb7_cover(bytes),
        BookFormat::Azw3 | BookFormat::Mobi => mobi::extract_mobi_cover(bytes),
        BookFormat::Fb2 => fb2::extract_fb2_cover(bytes),
        _ => None,
    };
    Ok(cover)
}

/// Extracts an embedded cover image `(mime_type, bytes)` from an e-book file on disk.
pub fn extract_cover(path: &Path) -> Result<Option<(String, Vec<u8>)>> {
    if let Some(ext) = path.extension().and_then(|e| e.to_str())
        && matches!(
            BookFormat::from_extension(ext),
            Some(BookFormat::Cbz | BookFormat::Cbt | BookFormat::Cbr | BookFormat::Cb7)
        ) {
            let _ = std::fs::metadata(path)?;
            return Ok(comics::extract_comic_cover(path));
        }
    let bytes = std::fs::read(path)?;
    let Some(fmt) = detect_format(Some(path), &bytes) else {
        return Ok(None);
    };
    extract_cover_bytes(&bytes, fmt)
}

/// Reads and parses an e-book file from disk.
pub fn parse_file(path: &Path, ocr_hook: Option<&dyn OcrHook>) -> Result<Document> {
    let bytes = std::fs::read(path)?;
    let source_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("document");
    let fmt = detect_format(Some(path), &bytes)
        .ok_or_else(|| FormatError::UnsupportedFormat(source_name.to_string()))?;
    parse_bytes(&bytes, fmt, source_name, ocr_hook)
}
