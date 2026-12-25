//! EPUB Book Editor / Tweak Book utilities.
//!
//! Provides pure-Rust archive inspection, entry read/write, NCX/Nav ToC editing,
//! book integrity checking (manifest, spine, XML well-formedness, broken links),
//! tag-safe smart punctuation, and zip-slip-safe unpack/repack round-trips.

use std::collections::HashSet;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};

use roxmltree::Document as XmlDoc;
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::error::{FormatError, Result};
use crate::markup::escape_xml;

/// Metadata summary for a single entry inside an EPUB archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpubEntryInfo {
    pub name: String,
    pub size: u64,
    pub compressed_size: u64,
    pub media_type: String,
    pub is_text: bool,
}

/// Hierarchical Table of Contents entry for [`edit_epub_toc`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TocEntry {
    pub title: String,
    pub href: String,
    #[serde(default)]
    pub children: Vec<TocEntry>,
}

/// Severity level for issues returned by [`check_epub_book`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BookCheckSeverity {
    Error,
    Warning,
    Info,
}

/// Diagnostic item emitted by [`check_epub_book`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookCheckIssue {
    pub severity: BookCheckSeverity,
    pub code: String,
    pub location: String,
    pub message: String,
}

/// List all non-directory entries inside an EPUB archive with inferred media types.
pub fn inspect_epub_entries(epub: &[u8]) -> Result<Vec<EpubEntryInfo>> {
    let mut archive = ZipArchive::new(Cursor::new(epub))
        .map_err(|e| FormatError::Zip(e.to_string()))?;
    let mut entries = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        let (media_type, is_text) = guess_media_type(&name);
        entries.push(EpubEntryInfo {
            name,
            size: entry.size(),
            compressed_size: entry.compressed_size(),
            media_type: media_type.to_string(),
            is_text,
        });
    }
    Ok(entries)
}

/// Maximum allowed uncompressed size for a single EPUB archive entry (64 MiB).
const MAX_EPUB_ENTRY_BYTES: u64 = 64 * 1024 * 1024;

fn read_zip_entry_bounded<R: Read>(entry: &mut R, declared_size: u64) -> Result<Vec<u8>> {
    let cap = declared_size
        .min(MAX_EPUB_ENTRY_BYTES)
        .min(1024 * 1024) as usize;
    let mut buf = Vec::with_capacity(cap);
    entry
        .by_ref()
        .take(MAX_EPUB_ENTRY_BYTES + 1)
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_EPUB_ENTRY_BYTES {
        return Err(FormatError::Zip(format!(
            "EPUB archive entry exceeds {MAX_EPUB_ENTRY_BYTES} byte limit"
        )));
    }
    Ok(buf)
}

/// Validate an EPUB archive entry name, rejecting empty strings, NUL bytes,
/// backslashes, leading slashes, ASCII Windows drive prefixes, `.` (`CurDir`),
/// and traversal/prefix components.
pub fn validate_epub_entry_name(name: &str) -> Result<&str> {
    let bytes = name.as_bytes();
    if name.is_empty()
        || name.contains('\0')
        || name.contains('\\')
        || name.starts_with('/')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || name.split('/').any(|seg| seg == "." || seg == "..")
    {
        return Err(FormatError::Zip(format!(
            "unsafe EPUB entry name: `{name}`"
        )));
    }
    let rel = Path::new(name);
    let mut has_normal = false;
    for comp in rel.components() {
        match comp {
            Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_)
            | Component::CurDir => {
                return Err(FormatError::Zip(format!(
                    "unsafe path in EPUB archive: `{name}`"
                )));
            }
            Component::Normal(_) => has_normal = true,
        }
    }
    if !has_normal {
        return Err(FormatError::Zip(format!(
            "unsafe EPUB entry name: `{name}`"
        )));
    }
    Ok(name)
}

/// Read the raw bytes of a named entry from an EPUB archive.
pub fn read_epub_entry(epub: &[u8], entry_name: &str) -> Result<Vec<u8>> {
    let entry_name = validate_epub_entry_name(entry_name)?;
    let mut archive = ZipArchive::new(Cursor::new(epub))
        .map_err(|e| FormatError::Zip(e.to_string()))?;
    let mut entry = archive
        .by_name(entry_name)
        .map_err(|e| FormatError::Zip(format!("missing EPUB entry `{entry_name}`: {e}")))?;
    let declared = entry.size();
    read_zip_entry_bounded(&mut entry, declared)
}

/// Replace (or insert) a single archive entry while keeping `mimetype` first and uncompressed.
pub fn write_epub_entry(epub: &[u8], entry_name: &str, content: &[u8]) -> Result<Vec<u8>> {
    let entry_name = validate_epub_entry_name(entry_name)?;
    let mut archive = ZipArchive::new(Cursor::new(epub))
        .map_err(|e| FormatError::Zip(e.to_string()))?;
    let mut out = Cursor::new(Vec::with_capacity(epub.len() + content.len()));
    {
        let mut writer = ZipWriter::new(&mut out);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

        // Always keep `mimetype` first and uncompressed.
        let mime_bytes = if entry_name == "mimetype" {
            content.to_vec()
        } else {
            archive
                .by_name("mimetype")
                .ok()
                .and_then(|mut e| {
                    let declared = e.size();
                    read_zip_entry_bounded(&mut e, declared).ok()
                })
                .unwrap_or_else(|| b"application/epub+zip".to_vec())
        };
        writer
            .start_file("mimetype", stored)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        writer.write_all(&mime_bytes)?;

        let mut replaced = entry_name == "mimetype";
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| FormatError::Zip(e.to_string()))?;
            let name = entry.name().to_string();
            if name == "mimetype" || entry.is_dir() {
                continue;
            }
            if name == entry_name {
                writer
                    .start_file(&name, deflated)
                    .map_err(|e| FormatError::Zip(e.to_string()))?;
                writer.write_all(content)?;
                replaced = true;
            } else {
                let declared = entry.size();
                let buf = read_zip_entry_bounded(&mut entry, declared)?;
                let opts = SimpleFileOptions::default().compression_method(entry.compression());
                writer
                    .start_file(&name, opts)
                    .map_err(|e| FormatError::Zip(e.to_string()))?;
                writer.write_all(&buf)?;
            }
        }

        if !replaced {
            writer
                .start_file(entry_name, deflated)
                .map_err(|e| FormatError::Zip(e.to_string()))?;
            writer.write_all(content)?;
        }

        writer
            .finish()
            .map_err(|e| FormatError::Zip(e.to_string()))?;
    }
    Ok(out.into_inner())
}

/// Update the EPUB's navigation ToC (EPUB 3 `nav` XHTML and/or EPUB 2 NCX) with `entries`.
pub fn edit_epub_toc(epub: &[u8], entries: &[TocEntry]) -> Result<Vec<u8>> {
    let container_bytes = read_epub_entry(epub, "META-INF/container.xml")?;
    let container_xml = String::from_utf8(container_bytes)
        .map_err(|e| FormatError::Xml(format!("container.xml utf8: {e}")))?;
    let opf_path = find_opf_path(&container_xml)?;
    let opf_dir = parent_dir(&opf_path);

    let opf_bytes = read_epub_entry(epub, &opf_path)?;
    let opf_xml = String::from_utf8(opf_bytes)
        .map_err(|e| FormatError::Xml(format!("OPF utf8: {e}")))?;
    let opf_doc = XmlDoc::parse(&opf_xml)
        .map_err(|e| FormatError::Xml(format!("invalid OPF XML: {e}")))?;

    let mut nav_path: Option<String> = None;
    let mut ncx_path: Option<String> = None;
    let mut title = String::from("Contents");
    let mut uid = String::from("urn:uuid:calibre-rs");

    for node in opf_doc.descendants().filter(|n| n.is_element()) {
        match node.tag_name().name() {
            "title" => {
                if let Some(t) = node.text()
                    && !t.trim().is_empty()
                {
                    title = t.trim().to_string();
                }
            }
            "identifier" => {
                if let Some(id) = node.text()
                    && !id.trim().is_empty()
                {
                    uid = id.trim().to_string();
                }
            }
            "item" => {
                let props = node.attribute("properties").unwrap_or("");
                let media_type = node.attribute("media-type").unwrap_or("");
                let href = node.attribute("href").unwrap_or("");
                if props.split_whitespace().any(|p| p == "nav") {
                    nav_path = Some(resolve_relative_path(&opf_dir, href));
                } else if media_type == "application/x-dtbncx+xml"
                    || href.to_ascii_lowercase().ends_with(".ncx")
                {
                    ncx_path = Some(resolve_relative_path(&opf_dir, href));
                }
            }
            _ => {}
        }
    }

    if nav_path.is_none() && ncx_path.is_none() {
        return Err(FormatError::Xml(
            "EPUB OPF declares neither an EPUB 3 nav document nor an EPUB 2 NCX".into(),
        ));
    }

    let mut updated = epub.to_vec();
    if let Some(ref np) = nav_path {
        let nav_xhtml = render_nav_xhtml(&title, entries);
        updated = write_epub_entry(&updated, np, nav_xhtml.as_bytes())?;
    }
    if let Some(ref xp) = ncx_path {
        let mut play_order = 1usize;
        let ncx_xml = render_ncx_xml(&uid, &title, entries, &mut play_order);
        updated = write_epub_entry(&updated, xp, ncx_xml.as_bytes())?;
    }
    Ok(updated)
}

/// Validate an EPUB archive: `mimetype`, `container.xml`, OPF manifest/spine consistency,
/// XHTML/XML well-formedness, and broken internal links/image references.
pub fn check_epub_book(epub: &[u8]) -> Result<Vec<BookCheckIssue>> {
    let mut archive = ZipArchive::new(Cursor::new(epub))
        .map_err(|e| FormatError::Zip(e.to_string()))?;
    let mut issues = Vec::new();
    let mut entry_names = HashSet::new();

    if archive.is_empty() {
        issues.push(BookCheckIssue {
            severity: BookCheckSeverity::Error,
            code: "empty_archive".into(),
            location: "archive".into(),
            message: "EPUB archive contains no entries".into(),
        });
        return Ok(issues);
    }

    // 1. Check `mimetype` entry position, compression, and content.
    {
        let mut first = archive
            .by_index(0)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        if first.name() != "mimetype" {
            issues.push(BookCheckIssue {
                severity: BookCheckSeverity::Error,
                code: "mimetype_not_first".into(),
                location: first.name().to_string(),
                message: "First ZIP entry must be `mimetype`".into(),
            });
        } else {
            if first.compression() != CompressionMethod::Stored {
                issues.push(BookCheckIssue {
                    severity: BookCheckSeverity::Error,
                    code: "mimetype_compressed".into(),
                    location: "mimetype".into(),
                    message: "`mimetype` entry must be stored uncompressed".into(),
                });
            }
            let declared = first.size();
            let body = read_zip_entry_bounded(&mut first, declared).unwrap_or_default();
            if body.trim_ascii() != b"application/epub+zip" {
                issues.push(BookCheckIssue {
                    severity: BookCheckSeverity::Error,
                    code: "mimetype_invalid".into(),
                    location: "mimetype".into(),
                    message: format!(
                        "Expected `application/epub+zip`, found `{}`",
                        String::from_utf8_lossy(&body)
                    ),
                });
            }
        }
    }

    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index(i)
            && !entry.is_dir()
        {
            entry_names.insert(entry.name().to_string());
        }
    }

    // 2. Check META-INF/container.xml -> OPF path.
    let container_bytes = match read_zip_opt(&mut archive, "META-INF/container.xml") {
        Some(b) => b,
        None => {
            issues.push(BookCheckIssue {
                severity: BookCheckSeverity::Error,
                code: "missing_container".into(),
                location: "META-INF/container.xml".into(),
                message: "Missing required META-INF/container.xml".into(),
            });
            return Ok(issues);
        }
    };
    let container_xml = String::from_utf8_lossy(&container_bytes).into_owned();
    let opf_path = match find_opf_path(&container_xml) {
        Ok(p) => p,
        Err(e) => {
            issues.push(BookCheckIssue {
                severity: BookCheckSeverity::Error,
                code: "invalid_container".into(),
                location: "META-INF/container.xml".into(),
                message: e.to_string(),
            });
            return Ok(issues);
        }
    };

    // 3. Parse OPF and verify manifest/spine entries.
    let opf_bytes = match read_zip_opt(&mut archive, &opf_path) {
        Some(b) => b,
        None => {
            issues.push(BookCheckIssue {
                severity: BookCheckSeverity::Error,
                code: "missing_opf".into(),
                location: opf_path,
                message: "OPF file referenced by container.xml does not exist".into(),
            });
            return Ok(issues);
        }
    };
    let opf_xml = String::from_utf8_lossy(&opf_bytes).into_owned();
    let opf_doc = match XmlDoc::parse(&opf_xml) {
        Ok(d) => d,
        Err(e) => {
            issues.push(BookCheckIssue {
                severity: BookCheckSeverity::Error,
                code: "invalid_opf_xml".into(),
                location: opf_path,
                message: format!("OPF XML parse error: {e}"),
            });
            return Ok(issues);
        }
    };

    let opf_dir = parent_dir(&opf_path);
    let mut manifest_ids = HashSet::new();
    let mut xhtml_paths = Vec::new();

    for item in opf_doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "item")
    {
        let id = item.attribute("id").unwrap_or("");
        let href = item.attribute("href").unwrap_or("");
        let media = item.attribute("media-type").unwrap_or("");
        if id.is_empty() || href.is_empty() {
            issues.push(BookCheckIssue {
                severity: BookCheckSeverity::Error,
                code: "invalid_manifest_item".into(),
                location: opf_path.clone(),
                message: "Manifest <item> missing required id or href".into(),
            });
            continue;
        }
        manifest_ids.insert(id.to_string());
        let resolved = resolve_relative_path(&opf_dir, href);
        if !entry_names.contains(&resolved) {
            issues.push(BookCheckIssue {
                severity: BookCheckSeverity::Error,
                code: "missing_manifest_file".into(),
                location: resolved.clone(),
                message: format!("Manifest item `{id}` points to missing file `{resolved}`"),
            });
        } else if media == "application/xhtml+xml"
            || resolved.to_ascii_lowercase().ends_with(".xhtml")
            || resolved.to_ascii_lowercase().ends_with(".html")
            || resolved.to_ascii_lowercase().ends_with(".htm")
        {
            xhtml_paths.push(resolved);
        }
    }

    for itemref in opf_doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "itemref")
    {
        let idref = itemref.attribute("idref").unwrap_or("");
        if !manifest_ids.contains(idref) {
            issues.push(BookCheckIssue {
                severity: BookCheckSeverity::Error,
                code: "broken_spine_ref".into(),
                location: opf_path.clone(),
                message: format!("Spine <itemref idref=\"{idref}\"> not found in manifest"),
            });
        }
    }

    // 4. Validate XHTML well-formedness and internal links/src attributes.
    for path in xhtml_paths {
        let Some(bytes) = read_zip_opt(&mut archive, &path) else {
            continue;
        };
        let text = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => {
                issues.push(BookCheckIssue {
                    severity: BookCheckSeverity::Error,
                    code: "invalid_utf8".into(),
                    location: path,
                    message: format!("XHTML entry is not valid UTF-8: {e}"),
                });
                continue;
            }
        };
        let parse_opts = roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        };
        let doc = match XmlDoc::parse_with_options(&text, parse_opts) {
            Ok(d) => d,
            Err(e) => {
                issues.push(BookCheckIssue {
                    severity: BookCheckSeverity::Error,
                    code: "invalid_xhtml".into(),
                    location: path,
                    message: format!("XHTML XML parse error: {e}"),
                });
                continue;
            }
        };
        let base_dir = parent_dir(&path);
        for node in doc.descendants().filter(|n| n.is_element()) {
            for attr_name in ["href", "src"] {
                if let Some(target) = node.attribute(attr_name) {
                    let trimmed = target.trim();
                    if trimmed.is_empty()
                        || trimmed.starts_with('#')
                        || trimmed.starts_with("http://")
                        || trimmed.starts_with("https://")
                        || trimmed.starts_with("mailto:")
                        || trimmed.starts_with("data:")
                    {
                        continue;
                    }
                    let file_part = trimmed.split('#').next().unwrap_or(trimmed);
                    if file_part.is_empty() {
                        continue;
                    }
                    let resolved = resolve_relative_path(&base_dir, file_part);
                    if !entry_names.contains(&resolved) {
                        issues.push(BookCheckIssue {
                            severity: BookCheckSeverity::Warning,
                            code: "broken_link".into(),
                            location: path.clone(),
                            message: format!(
                                "Attribute {attr_name}=\"{trimmed}\" points to missing entry `{resolved}`"
                            ),
                        });
                    }
                }
            }
        }
    }

    Ok(issues)
}

/// Apply typographic smart punctuation (curly quotes, em/en dashes, ellipses)
/// while preserving any `<...>` XML/HTML tags verbatim.
pub fn smarten_punctuation(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len() + 16);
    let mut in_tag = false;
    let mut i = 0usize;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '<' {
            in_tag = true;
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == '>' && in_tag {
            in_tag = false;
            out.push(ch);
            i += 1;
            continue;
        }
        if in_tag {
            out.push(ch);
            i += 1;
            continue;
        }

        // Ellipsis: ...
        if ch == '.' && i + 2 < chars.len() && chars[i + 1] == '.' && chars[i + 2] == '.' {
            out.push('…');
            i += 3;
            continue;
        }
        // Em-dash: --- or --
        if ch == '-' && i + 2 < chars.len() && chars[i + 1] == '-' && chars[i + 2] == '-' {
            out.push('—');
            i += 3;
            continue;
        }
        if ch == '-' && i + 1 < chars.len() && chars[i + 1] == '-' {
            out.push('—');
            i += 2;
            continue;
        }
        // En-dash between digits (e.g. 1990-1999)
        if ch == '-'
            && i > 0
            && i + 1 < chars.len()
            && chars[i - 1].is_ascii_digit()
            && chars[i + 1].is_ascii_digit()
        {
            out.push('–');
            i += 1;
            continue;
        }
        // Double quote: opening vs closing
        if ch == '"' {
            let prev = out.chars().last();
            let opening = matches!(prev, None | Some(' ' | '\t' | '\n' | '\r' | '(' | '[' | '{' | '—' | '–' | '>'));
            out.push(if opening { '“' } else { '”' });
            i += 1;
            continue;
        }
        // Single quote / apostrophe: opening vs closing
        if ch == '\'' {
            let prev = out.chars().last();
            let opening = matches!(prev, None | Some(' ' | '\t' | '\n' | '\r' | '(' | '[' | '{' | '—' | '–' | '“' | '>'));
            out.push(if opening { '‘' } else { '’' });
            i += 1;
            continue;
        }

        out.push(ch);
        i += 1;
    }
    out
}

/// Unpack an EPUB archive into `dest_dir`, rejecting zip-slip path traversal entries.
pub fn unpack_epub(epub: &[u8], dest_dir: &Path) -> Result<Vec<PathBuf>> {
    fs::create_dir_all(dest_dir)?;
    let mut archive = ZipArchive::new(Cursor::new(epub))
        .map_err(|e| FormatError::Zip(e.to_string()))?;
    let mut extracted = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        let rel = Path::new(entry.name());
        if rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err(FormatError::Zip(format!(
                "unsafe path in EPUB archive: `{}`",
                entry.name()
            )));
        }
        let target = dest_dir.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let declared = entry.size();
        let buf = read_zip_entry_bounded(&mut entry, declared)?;
        fs::write(&target, buf)?;
        extracted.push(target);
    }
    Ok(extracted)
}

/// Repack an unpacked EPUB directory back into valid EPUB bytes with `mimetype` first & stored.
pub fn repack_epub(src_dir: &Path) -> Result<Vec<u8>> {
    let mut files = Vec::new();
    collect_files_recursive(src_dir, src_dir, &mut files)?;
    files.sort();

    let mut out = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut out);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let mimetype_path = src_dir.join("mimetype");
        let mime_bytes = if mimetype_path.is_file() {
            fs::read(&mimetype_path)?
        } else {
            b"application/epub+zip".to_vec()
        };
        writer
            .start_file("mimetype", stored)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        writer.write_all(&mime_bytes)?;

        for rel in files {
            if rel == "mimetype" {
                continue;
            }
            let bytes = fs::read(src_dir.join(&rel))?;
            writer
                .start_file(&rel, deflated)
                .map_err(|e| FormatError::Zip(e.to_string()))?;
            writer.write_all(&bytes)?;
        }
        writer
            .finish()
            .map_err(|e| FormatError::Zip(e.to_string()))?;
    }
    Ok(out.into_inner())
}

fn collect_files_recursive(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_files_recursive(root, &path, out)?;
        } else if path.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

fn read_zip_opt<R: Read + std::io::Seek>(archive: &mut ZipArchive<R>, name: &str) -> Option<Vec<u8>> {
    let mut entry = archive.by_name(name).ok()?;
    let declared = entry.size();
    read_zip_entry_bounded(&mut entry, declared).ok()
}

fn find_opf_path(container_xml: &str) -> Result<String> {
    let doc = XmlDoc::parse(container_xml)
        .map_err(|e| FormatError::Xml(format!("invalid container.xml: {e}")))?;
    doc.descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "rootfile")
        .and_then(|n| n.attribute("full-path"))
        .map(str::to_string)
        .ok_or_else(|| FormatError::Xml("container.xml missing <rootfile full-path=...>".into()))
}

fn parent_dir(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(d, _)| d.to_string())
        .unwrap_or_default()
}

fn resolve_relative_path(base_dir: &str, href: &str) -> String {
    let joined = if base_dir.is_empty() {
        href.to_string()
    } else {
        format!("{base_dir}/{href}")
    };
    let mut stack: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    stack.join("/")
}

fn guess_media_type(name: &str) -> (&'static str, bool) {
    let lower = name.to_ascii_lowercase();
    if name == "mimetype" {
        ("text/plain", true)
    } else if lower.ends_with(".xhtml") || lower.ends_with(".html") || lower.ends_with(".htm") {
        ("application/xhtml+xml", true)
    } else if lower.ends_with(".css") {
        ("text/css", true)
    } else if lower.ends_with(".opf") {
        ("application/oebps-package+xml", true)
    } else if lower.ends_with(".ncx") {
        ("application/x-dtbncx+xml", true)
    } else if lower.ends_with(".xml") {
        ("application/xml", true)
    } else if lower.ends_with(".svg") {
        ("image/svg+xml", true)
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        ("image/jpeg", false)
    } else if lower.ends_with(".png") {
        ("image/png", false)
    } else if lower.ends_with(".gif") {
        ("image/gif", false)
    } else if lower.ends_with(".woff2") {
        ("font/woff2", false)
    } else if lower.ends_with(".ttf") {
        ("font/ttf", false)
    } else if lower.ends_with(".otf") {
        ("font/otf", false)
    } else {
        ("application/octet-stream", false)
    }
}

fn render_nav_xhtml(title: &str, entries: &[TocEntry]) -> String {
    fn render_list(entries: &[TocEntry]) -> String {
        let mut s = String::from("<ol>\n");
        for e in entries {
            s.push_str(&format!(
                "  <li><a href=\"{}\">{}</a>",
                escape_xml(&e.href),
                escape_xml(&e.title)
            ));
            if !e.children.is_empty() {
                s.push('\n');
                s.push_str(&render_list(&e.children));
            }
            s.push_str("</li>\n");
        }
        s.push_str("</ol>\n");
        s
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE html>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\">\n<head><title>{}</title></head>\n<body>\n<nav epub:type=\"toc\">\n<h1>Contents</h1>\n{}</nav>\n</body>\n</html>\n",
        escape_xml(title),
        render_list(entries)
    )
}

fn render_ncx_xml(uid: &str, title: &str, entries: &[TocEntry], play_order: &mut usize) -> String {
    fn render_points(entries: &[TocEntry], play_order: &mut usize) -> String {
        let mut s = String::new();
        for e in entries {
            let order = *play_order;
            *play_order += 1;
            s.push_str(&format!(
                "<navPoint id=\"np-{order}\" playOrder=\"{order}\">\n<navLabel><text>{}</text></navLabel>\n<content src=\"{}\"/>\n",
                escape_xml(&e.title),
                escape_xml(&e.href)
            ));
            if !e.children.is_empty() {
                s.push_str(&render_points(&e.children, play_order));
            }
            s.push_str("</navPoint>\n");
        }
        s
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\">\n<head><meta name=\"dtb:uid\" content=\"{}\"/></head>\n<docTitle><text>{}</text></docTitle>\n<navMap>\n{}</navMap>\n</ncx>\n",
        escape_xml(uid),
        escape_xml(title),
        render_points(entries, play_order)
    )
}

/// Default maximum number of savepoints retained by [`SavepointManager`].
pub const DEFAULT_MAX_SAVEPOINTS: usize = 50;

/// Metadata summary for a single EPUB Tweak Book savepoint/checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavepointMeta {
    pub id: usize,
    pub label: String,
    pub byte_len: usize,
    pub entry_count: usize,
}

#[derive(Debug, Clone)]
struct Savepoint {
    meta: SavepointMeta,
    snapshot: Vec<u8>,
}

/// Bounded checkpoint/savepoint undo/redo engine matching upstream Calibre
/// `tweak_book/undo.py` (`test_undo.py`) semantics:
///
/// - `create_savepoint` appends a checkpoint, prunes any forward redo history
///   after the current cursor, and evicts the oldest savepoints when the
///   configured `max_savepoints` cap is exceeded.
/// - `undo` / `redo` move the cursor backward / forward without losing redo
///   history.
/// - `rewind` jumps back to the earliest retained savepoint (or `rewind_to(id)`
///   for a specific checkpoint), keeping newer savepoints redoable.
#[derive(Debug, Clone)]
pub struct SavepointManager {
    max_savepoints: usize,
    next_id: usize,
    cursor: usize,
    states: Vec<Savepoint>,
}

impl Default for SavepointManager {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_SAVEPOINTS)
    }
}

impl SavepointManager {
    /// Create a new [`SavepointManager`] retaining at most `max_savepoints` snapshots (min 1).
    pub fn new(max_savepoints: usize) -> Self {
        Self {
            max_savepoints: max_savepoints.max(1),
            next_id: 1,
            cursor: 0,
            states: Vec::new(),
        }
    }

    /// Maximum number of savepoints retained before oldest eviction occurs.
    pub fn max_savepoints(&self) -> usize {
        self.max_savepoints
    }

    /// Total number of retained savepoints.
    pub fn len(&self) -> usize {
        self.states.len()
    }

    /// Returns `true` if no savepoints have been recorded yet.
    pub fn is_empty(&self) -> bool {
        self.states.is_empty()
    }

    /// Zero-based index of the currently active savepoint, if any.
    pub fn current_index(&self) -> Option<usize> {
        if self.states.is_empty() {
            None
        } else {
            Some(self.cursor)
        }
    }

    /// Returns `true` when stepping backward via [`Self::undo`] is possible.
    pub fn can_undo(&self) -> bool {
        !self.states.is_empty() && self.cursor > 0
    }

    /// Returns `true` when stepping forward via [`Self::redo`] is possible.
    pub fn can_redo(&self) -> bool {
        !self.states.is_empty() && self.cursor + 1 < self.states.len()
    }

    /// Record a new savepoint snapshot, pruning any redo branch and evicting oldest entries
    /// beyond `max_savepoints`.
    pub fn create_savepoint(&mut self, label: impl Into<String>, snapshot: Vec<u8>) -> SavepointMeta {
        if !self.states.is_empty() && self.cursor + 1 < self.states.len() {
            self.states.truncate(self.cursor + 1);
        }

        let entry_count = inspect_epub_entries(&snapshot).map(|v| v.len()).unwrap_or(0);
        let id = self.next_id;
        self.next_id += 1;
        let meta = SavepointMeta {
            id,
            label: label.into(),
            byte_len: snapshot.len(),
            entry_count,
        };
        self.states.push(Savepoint {
            meta: meta.clone(),
            snapshot,
        });

        while self.states.len() > self.max_savepoints {
            self.states.remove(0);
        }
        self.cursor = self.states.len() - 1;
        meta
    }

    /// Metadata and snapshot bytes for the currently active savepoint.
    pub fn current(&self) -> Option<(&SavepointMeta, &[u8])> {
        self.states
            .get(self.cursor)
            .map(|sp| (&sp.meta, sp.snapshot.as_slice()))
    }

    /// Metadata summaries for all retained savepoints in chronological order.
    pub fn list_savepoints(&self) -> Vec<SavepointMeta> {
        self.states.iter().map(|sp| sp.meta.clone()).collect()
    }

    /// Step backward to the previous savepoint, returning `None` if at the oldest state.
    pub fn undo(&mut self) -> Option<(&SavepointMeta, &[u8])> {
        if !self.can_undo() {
            return None;
        }
        self.cursor -= 1;
        self.current()
    }

    /// Step forward to the next savepoint, returning `None` if at the latest state.
    pub fn redo(&mut self) -> Option<(&SavepointMeta, &[u8])> {
        if !self.can_redo() {
            return None;
        }
        self.cursor += 1;
        self.current()
    }

    /// Jump back to the oldest retained savepoint while keeping newer states redoable.
    pub fn rewind(&mut self) -> Option<(&SavepointMeta, &[u8])> {
        if self.states.is_empty() {
            return None;
        }
        self.cursor = 0;
        self.current()
    }

    /// Jump to a specific savepoint by ID while keeping newer states redoable.
    pub fn rewind_to(&mut self, id: usize) -> Option<(&SavepointMeta, &[u8])> {
        let idx = self.states.iter().position(|sp| sp.meta.id == id)?;
        self.cursor = idx;
        self.current()
    }

    /// Discard all recorded savepoints and reset cursor state.
    pub fn clear(&mut self) {
        self.states.clear();
        self.cursor = 0;
    }
}

#[cfg(test)]
mod savepoint_tests {
    use super::*;
    use crate::{Block, BlockKind, Chapter, Document, write_epub_bytes};

    fn make_epub(text: &str) -> Vec<u8> {
        let doc = Document::new(
            "Undo Test",
            "EPUB",
            vec![Chapter::from_blocks(
                "Ch 1",
                vec![Block::new("p1", BlockKind::Paragraph, "ch1", text)],
            )],
        );
        write_epub_bytes(&doc).expect("build test epub")
    }

    #[test]
    fn savepoints_undo_redo_rewind_and_pruning() {
        let mut mgr = SavepointManager::new(10);
        assert!(mgr.is_empty());
        assert!(!mgr.can_undo());
        assert!(!mgr.can_redo());
        assert!(mgr.undo().is_none());
        assert!(mgr.redo().is_none());
        assert!(mgr.rewind().is_none());

        let s1 = mgr.create_savepoint("initial", b"v1".to_vec());
        let s2 = mgr.create_savepoint("edit-1", b"v2".to_vec());
        let s3 = mgr.create_savepoint("edit-2", b"v3".to_vec());
        assert_eq!(mgr.len(), 3);
        assert_eq!(mgr.current_index(), Some(2));
        assert!(mgr.can_undo());
        assert!(!mgr.can_redo());
        assert_eq!(mgr.current().unwrap().1, b"v3");

        // Undo back to s2, then s1, then boundary returns None.
        let (meta, bytes) = mgr.undo().unwrap();
        assert_eq!(meta.id, s2.id);
        assert_eq!(bytes, b"v2");
        assert!(mgr.can_redo());
        let (meta, bytes) = mgr.undo().unwrap();
        assert_eq!(meta.id, s1.id);
        assert_eq!(bytes, b"v1");
        assert!(!mgr.can_undo());
        assert!(mgr.undo().is_none());

        // Redo moves forward to s2 and s3.
        assert_eq!(mgr.redo().unwrap().0.id, s2.id);
        assert_eq!(mgr.redo().unwrap().0.id, s3.id);
        assert!(!mgr.can_redo());
        assert!(mgr.redo().is_none());

        // Rewind jumps to oldest while keeping redo branch intact.
        assert_eq!(mgr.rewind().unwrap().0.id, s1.id);
        assert_eq!(mgr.current_index(), Some(0));
        assert!(mgr.can_redo());
        assert_eq!(mgr.rewind_to(s2.id).unwrap().1, b"v2");

        // New savepoint after undo prunes s3 (redo branch).
        let s4 = mgr.create_savepoint("branch", b"v4".to_vec());
        assert_eq!(mgr.len(), 3);
        assert!(!mgr.can_redo());
        let ids: Vec<usize> = mgr.list_savepoints().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, vec![s1.id, s2.id, s4.id]);
        assert_eq!(mgr.current().unwrap().1, b"v4");
        assert!(mgr.rewind_to(s3.id).is_none());
    }

    #[test]
    fn savepoints_evict_oldest_when_max_exceeded() {
        let mut mgr = SavepointManager::new(3);
        let _s1 = mgr.create_savepoint("s1", b"1".to_vec());
        let s2 = mgr.create_savepoint("s2", b"2".to_vec());
        let s3 = mgr.create_savepoint("s3", b"3".to_vec());
        let s4 = mgr.create_savepoint("s4", b"4".to_vec());

        assert_eq!(mgr.len(), 3);
        let ids: Vec<usize> = mgr.list_savepoints().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, vec![s2.id, s3.id, s4.id]);
        assert_eq!(mgr.current_index(), Some(2));
        assert_eq!(mgr.rewind().unwrap().0.id, s2.id);
    }

    #[test]
    fn savepoints_restore_epub_entry_bytes() {
        let epub_v1 = make_epub("Original chapter prose.");
        let xhtml_name = inspect_epub_entries(&epub_v1)
            .unwrap()
            .into_iter()
            .find(|e| e.name.ends_with(".xhtml") && !e.name.contains("nav"))
            .unwrap()
            .name;
        let orig_bytes = read_epub_entry(&epub_v1, &xhtml_name).unwrap();
        let epub_v2 = write_epub_entry(&epub_v1, &xhtml_name, br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>E</title></head><body><p>Edited prose.</p></body></html>"#).unwrap();

        let mut mgr = SavepointManager::default();
        let m1 = mgr.create_savepoint("before edit", epub_v1);
        assert!(m1.entry_count >= 3);
        mgr.create_savepoint("after edit", epub_v2);

        let (_, undone) = mgr.undo().unwrap();
        assert_eq!(read_epub_entry(undone, &xhtml_name).unwrap(), orig_bytes);

        let (_, redone) = mgr.redo().unwrap();
        let redone_text = String::from_utf8(read_epub_entry(redone, &xhtml_name).unwrap()).unwrap();
        assert!(redone_text.contains("Edited prose."));
    }

    #[test]
    fn epub_entry_validation_rejects_traversal_and_invalid_names() {
        let epub = make_epub("Safe prose.");
        for bad in [
            "",
            ".",
            "./.",
            "../etc/passwd",
            "/etc/passwd",
            "OEBPS/../../secret.txt",
            "OEBPS\\content.opf",
            "OEBPS/ch1.xhtml\0.txt",
        ] {
            assert!(
                validate_epub_entry_name(bad).is_err(),
                "expected validate_epub_entry_name({bad:?}) to fail"
            );
            assert!(
                read_epub_entry(&epub, bad).is_err(),
                "expected read_epub_entry({bad:?}) to fail"
            );
            assert!(
                write_epub_entry(&epub, bad, b"pwned").is_err(),
                "expected write_epub_entry({bad:?}) to fail"
            );
        }
        assert_eq!(
            validate_epub_entry_name("OEBPS/content.opf").unwrap(),
            "OEBPS/content.opf"
        );
        assert_eq!(validate_epub_entry_name("mimetype").unwrap(), "mimetype");
    }
}
