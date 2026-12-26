//! MIME type mapping and safe path validation for served book formats.

use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

/// Failure mode when validating a book asset path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathValidationError {
    BadRequest(String),
    NotFound(String),
}

/// Validates a requested format extension token (e.g., `m4b`, `epub`).
///
/// Rejects empty values, path separators, dots, percent-encoding remnants, null bytes,
/// and anything outside ASCII alphanumeric, `_`, or `-`.
pub fn validate_format_token(fmt: &str) -> Result<String, PathValidationError> {
    if fmt.is_empty() {
        return Err(PathValidationError::BadRequest("empty format".into()));
    }
    if fmt.len() > 32
        || !fmt
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(PathValidationError::BadRequest(format!(
            "invalid format token: {fmt:?}"
        )));
    }
    Ok(fmt.to_ascii_uppercase())
}

/// Verifies that a relative database path contains only normal path components.
pub fn validate_relative_book_dir(rel: &str) -> Result<PathBuf, PathValidationError> {
    let path = Path::new(rel);
    if rel.is_empty() || path.is_absolute() {
        return Err(PathValidationError::BadRequest(
            "invalid book directory path".into(),
        ));
    }
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            _ => {
                return Err(PathValidationError::BadRequest(
                    "unsafe book directory path".into(),
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(PathValidationError::BadRequest(
            "empty book directory path".into(),
        ));
    }
    Ok(clean)
}

/// Resolves and canonicalizes a file path, guaranteeing it stays strictly inside
/// `library_root/<book_rel_dir>` and is a regular file (blocking symlink escapes).
pub fn resolve_safe_asset_path(
    library_root: &Path,
    book_rel_dir: &str,
    candidate: &Path,
) -> Result<PathBuf, PathValidationError> {
    let safe_rel = validate_relative_book_dir(book_rel_dir)?;
    let canon_root = fs::canonicalize(library_root)
        .map_err(|_| PathValidationError::NotFound("library root unavailable".into()))?;

    let expected_book_dir = library_root.join(&safe_rel);
    let canon_book_dir = fs::canonicalize(&expected_book_dir)
        .map_err(|_| PathValidationError::NotFound("book directory not found".into()))?;
    if !canon_book_dir.starts_with(&canon_root) {
        return Err(PathValidationError::BadRequest(
            "book directory escapes library root".into(),
        ));
    }

    let meta = match fs::symlink_metadata(candidate) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Err(PathValidationError::NotFound("asset not found".into()));
        }
        Err(_) => {
            return Err(PathValidationError::BadRequest("asset path invalid".into()));
        }
    };

    if meta.file_type().is_symlink() {
        let canon_target = fs::canonicalize(candidate).map_err(|_| {
            PathValidationError::BadRequest("dangling or unsafe symlink rejected".into())
        })?;
        if !canon_target.starts_with(&canon_book_dir) || !canon_target.starts_with(&canon_root) {
            return Err(PathValidationError::BadRequest(
                "symlink escapes book directory".into(),
            ));
        }
        if !canon_target.is_file() {
            return Err(PathValidationError::BadRequest(
                "asset is not a regular file".into(),
            ));
        }
        return Ok(canon_target);
    }

    let canon_file = fs::canonicalize(candidate)
        .map_err(|_| PathValidationError::NotFound("asset not found".into()))?;
    if !canon_file.starts_with(&canon_book_dir) || !canon_file.starts_with(&canon_root) {
        return Err(PathValidationError::BadRequest(
            "asset path escapes book directory".into(),
        ));
    }
    if !canon_file.is_file() {
        return Err(PathValidationError::BadRequest(
            "asset is not a regular file".into(),
        ));
    }
    Ok(canon_file)
}

/// Returns the HTTP `Content-Type` header value for a Calibre format extension.
pub fn mime_for_format(format: &str) -> &'static str {
    match format.to_ascii_lowercase().as_str() {
        "m4b" | "m4a" | "mp4" => "audio/mp4",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "wav" => "audio/wav",
        "aac" => "audio/aac",
        "epub" => "application/epub+zip",
        "pdf" => "application/pdf",
        "mobi" | "prc" => "application/x-mobipocket-ebook",
        "azw" | "azw3" => "application/vnd.amazon.ebook",
        "fb2" => "application/x-fictionbook+xml",
        "cbz" => "application/vnd.comicbook+zip",
        "cbt" => "application/vnd.comicbook+tar",
        "cbr" => "application/vnd.comicbook-rar",
        "cb7" => "application/x-cb7",
        "txt" | "md" | "markdown" => "text/plain; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "xhtml" => "application/xhtml+xml; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "xml" | "opf" => "application/xml; charset=utf-8",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

/// Sanitizes a filename for use in `Content-Disposition`.
pub fn safe_download_filename(name: &str, format: &str) -> String {
    let mut base: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
        .collect();
    if base.trim().is_empty() {
        base = "book".to_string();
    }
    let ext = format.to_ascii_lowercase();
    let suffix = format!(".{ext}");
    if base.to_ascii_lowercase().ends_with(&suffix) {
        base
    } else {
        format!("{base}{suffix}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_format_tokens() {
        assert_eq!(validate_format_token("m4b"), Ok("M4B".to_string()));
        assert_eq!(validate_format_token("EPUB"), Ok("EPUB".to_string()));
        assert_eq!(validate_format_token("azw3"), Ok("AZW3".to_string()));
        assert!(validate_format_token("").is_err());
        assert!(validate_format_token("../etc").is_err());
        assert!(validate_format_token("..%2Fmetadata.db").is_err());
        assert!(validate_format_token("epub/../../x").is_err());
        assert!(validate_format_token("foo\\bar").is_err());
        assert!(validate_format_token("foo.bar").is_err());
        assert!(validate_format_token("a\0b").is_err());
    }

    #[test]
    fn validates_relative_book_dirs() {
        assert!(validate_relative_book_dir("Frank Herbert/Dune (1)").is_ok());
        assert!(validate_relative_book_dir("../outside").is_err());
        assert!(validate_relative_book_dir("/etc/passwd").is_err());
        assert!(validate_relative_book_dir("").is_err());
    }
}
