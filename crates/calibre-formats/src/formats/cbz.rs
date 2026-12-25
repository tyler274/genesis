//! Pure-Rust CBZ (Comic Book ZIP) parser with natural page ordering,
//! `ComicInfo.xml` v2.1 metadata extraction, zip-slip protection, and
//! cover extraction honoring `FrontCover`.

use std::io::Cursor;
use std::path::Path;

use zip::ZipArchive;

use crate::error::{FormatError, Result};
use crate::formats::comics::{
    MAX_IMAGE_BYTES, MAX_XML_BYTES, ComicInfoMetadata, build_comic_document, collect_cbz_entries,
    parse_comic_info_xml, read_zip_entry_capped,
};
use crate::formats::pdf::OcrHook;
use crate::ir::Document;

/// Fast cover extraction from a CBZ archive.
/// Honors `ComicInfo.xml` `FrontCover` page if declared, else returns page 0.
pub fn extract_cbz_cover(bytes: &[u8]) -> Option<(String, Vec<u8>)> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).ok()?;
    let (ci_name, pages) = collect_cbz_entries(&mut archive).ok()?;
    if pages.is_empty() {
        return None;
    }
    let info = ci_name
        .and_then(|name| read_zip_entry_capped(&mut archive, &name, MAX_XML_BYTES).ok())
        .map(|raw| parse_comic_info_xml(&raw))
        .unwrap_or_default();
    let cover_idx = info
        .front_cover_index()
        .filter(|&idx| idx < pages.len())
        .unwrap_or(0);
    let (name, mime) = &pages[cover_idx];
    let data = read_zip_entry_capped(&mut archive, name, MAX_IMAGE_BYTES).ok()?;
    Some(((*mime).to_string(), data))
}

/// Parses a CBZ comic archive into a canonical [`Document`].
pub fn parse_cbz_bytes(
    bytes: &[u8],
    source_name: &str,
    ocr_hook: Option<&dyn OcrHook>,
) -> Result<Document> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| FormatError::Zip(format!("invalid CBZ archive `{source_name}`: {e}")))?;

    let (comic_info_name, pages) = collect_cbz_entries(&mut archive)?;

    let info = if let Some(name) = comic_info_name {
        read_zip_entry_capped(&mut archive, &name, MAX_XML_BYTES)
            .map(|raw| parse_comic_info_xml(&raw))
            .unwrap_or_default()
    } else {
        ComicInfoMetadata::default()
    };

    if pages.is_empty() {
        return Err(FormatError::EmptyDocument(format!(
            "CBZ `{source_name}` contains no image pages"
        )));
    }

    let cover_idx = info
        .front_cover_index()
        .filter(|&idx| idx < pages.len())
        .unwrap_or(0);
    let cover_image = read_zip_entry_capped(&mut archive, &pages[cover_idx].0, MAX_IMAGE_BYTES)
        .ok()
        .map(|data| (pages[cover_idx].1.to_string(), data));

    build_comic_document("CBZ", "cbz", source_name, info, &pages, cover_image, bytes, ocr_hook)
}

/// Parses a CBZ file from disk.
pub fn parse_cbz_file(path: &Path, ocr_hook: Option<&dyn OcrHook>) -> Result<Document> {
    let bytes = std::fs::read(path)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("comic.cbz");
    parse_cbz_bytes(&bytes, name, ocr_hook)
}
