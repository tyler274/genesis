//! Pure-Rust CBZ (Comic Book ZIP) writer with path-traversal validation,
//! natural page ordering, and optional `ComicInfo.xml` v2.1 embedding.

use std::collections::HashSet;
use std::io::{Cursor, Write};
use std::path::Path;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::error::{FormatError, Result};
use crate::formats::comics::{
    ComicInfoMetadata, is_comic_info_name, natural_cmp, render_comic_info_xml,
    validate_archive_entry_name,
};

/// Writes a CBZ archive to bytes from `(entry_name, image_bytes)` pages and
/// optional [`ComicInfoMetadata`]. Rejects path traversal, absolute paths,
/// NUL bytes, duplicate entries, and empty page lists.
pub fn write_cbz_bytes(
    pages: &[(&str, &[u8])],
    comic_info: Option<&ComicInfoMetadata>,
) -> Result<Vec<u8>> {
    if pages.is_empty() {
        return Err(FormatError::InvalidArgument(
            "CBZ archive requires at least one page".to_string(),
        ));
    }

    let mut validated: Vec<(String, &[u8])> = Vec::with_capacity(pages.len());
    let mut seen = HashSet::with_capacity(pages.len());
    for (raw_name, data) in pages {
        let clean = validate_archive_entry_name(raw_name)?;
        if comic_info.is_some() && is_comic_info_name(&clean) {
            return Err(FormatError::InvalidArgument(format!(
                "page entry `{clean}` collides with ComicInfo.xml"
            )));
        }
        if !seen.insert(clean.to_ascii_lowercase()) {
            return Err(FormatError::InvalidArgument(format!(
                "duplicate CBZ entry `{clean}`"
            )));
        }
        validated.push((clean, *data));
    }

    validated.sort_by(|a, b| natural_cmp(&a.0, &b.0));

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        for (name, data) in validated {
            zip.start_file(&name, stored).map_err(|e| {
                FormatError::Zip(format!("failed to start CBZ entry `{name}`: {e}"))
            })?;
            zip.write_all(data)?;
        }

        if let Some(info) = comic_info {
            let xml = render_comic_info_xml(info);
            zip.start_file("ComicInfo.xml", deflated).map_err(|e| {
                FormatError::Zip(format!("failed to write ComicInfo.xml: {e}"))
            })?;
            zip.write_all(xml.as_bytes())?;
        }

        zip.finish()
            .map_err(|e| FormatError::Zip(format!("failed to finish CBZ archive: {e}")))?;
    }

    Ok(cursor.into_inner())
}

/// Writes a CBZ archive to disk.
pub fn write_cbz_file(
    path: &Path,
    pages: &[(&str, &[u8])],
    comic_info: Option<&ComicInfoMetadata>,
) -> Result<()> {
    let bytes = write_cbz_bytes(pages, comic_info)?;
    std::fs::write(path, bytes)?;
    Ok(())
}
