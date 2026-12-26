//! Upstream Calibre parity tools: bulk metadata editing, bulk regex replace,
//! duplicate detection, and save-to-disk path template rendering.
//!
//! All database operations go strictly through typed SeaORM 2.0 entities.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use regex::Regex;
use sea_orm::EntityTrait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::entities::library_id;
use crate::error::{Error, Result};
use crate::library::{BookRecord, Library, MetadataUpdate};
use crate::text::ascii_filename;

/// Read the library's persistent UUID from the typed SeaORM `library_id` table.
pub async fn library_uuid(lib: &Library) -> Result<String> {
    let row = library_id::Entity::find().one(lib.db()).await?;
    Ok(row
        .map(|r| r.uuid)
        .unwrap_or_else(|| "00000000-0000-0000-0000-000000000000".to_string()))
}

/// Patch applied to multiple books via [`bulk_edit_metadata`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BulkMetadataPatch {
    pub title: Option<String>,
    pub authors: Option<Vec<String>>,
    /// Replace all tags with this list (takes precedence over `add_tags` / `remove_tags` if set).
    pub replace_tags: Option<Vec<String>>,
    /// Tags to add (merged case-insensitively with existing tags).
    #[serde(default)]
    pub add_tags: Vec<String>,
    /// Tags to remove (matched case-insensitively).
    #[serde(default)]
    pub remove_tags: Vec<String>,
    /// `Some(Some(s))` sets series, `Some(None)` clears series, `None` leaves unchanged.
    pub series: Option<Option<String>>,
    pub series_index: Option<f64>,
    pub publisher: Option<Option<String>>,
    pub comments: Option<Option<String>>,
    pub rating: Option<Option<i64>>,
    pub languages: Option<Vec<String>>,
    /// Identifiers to add or overwrite.
    #[serde(default)]
    pub add_identifiers: BTreeMap<String, String>,
    /// Identifier keys to remove (matched lowercase).
    #[serde(default)]
    pub remove_identifiers: Vec<String>,
}

/// Target metadata field for [`bulk_regex_replace`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BulkTextField {
    Title,
    Authors,
    Tags,
    Series,
    Publisher,
    Comments,
    Identifier(String),
}

/// Summary of a single book modified by [`bulk_regex_replace`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkReplaceChange {
    pub book_id: i64,
    pub before: String,
    pub after: String,
}

/// Apply a [`BulkMetadataPatch`] to every book in `book_ids` using typed SeaORM APIs.
///
/// Returns the updated [`BookRecord`] for each book ID in input order.
pub async fn bulk_edit_metadata(
    lib: &Library,
    book_ids: &[i64],
    patch: &BulkMetadataPatch,
) -> Result<Vec<BookRecord>> {
    let mut updated = Vec::with_capacity(book_ids.len());
    for &book_id in book_ids {
        let existing = lib.get_book(book_id).await?;

        let tags = if let Some(ref replacement) = patch.replace_tags {
            Some(replacement.clone())
        } else if !patch.add_tags.is_empty() || !patch.remove_tags.is_empty() {
            let remove_lower: BTreeSet<String> = patch
                .remove_tags
                .iter()
                .map(|t| t.trim().to_ascii_lowercase())
                .filter(|t| !t.is_empty())
                .collect();
            let mut merged: Vec<String> = existing
                .tags
                .iter()
                .filter(|t| !remove_lower.contains(&t.trim().to_ascii_lowercase()))
                .cloned()
                .collect();
            let mut seen_lower: BTreeSet<String> = merged
                .iter()
                .map(|t| t.trim().to_ascii_lowercase())
                .collect();
            for tag in &patch.add_tags {
                let trimmed = tag.trim();
                if !trimmed.is_empty() && seen_lower.insert(trimmed.to_ascii_lowercase()) {
                    merged.push(trimmed.to_string());
                }
            }
            Some(merged)
        } else {
            None
        };

        let identifiers =
            if !patch.add_identifiers.is_empty() || !patch.remove_identifiers.is_empty() {
                let mut map = existing.identifiers.clone();
                for key in &patch.remove_identifiers {
                    map.remove(&key.trim().to_ascii_lowercase());
                }
                for (k, v) in &patch.add_identifiers {
                    let key = k.trim().to_ascii_lowercase();
                    if !key.is_empty() {
                        map.insert(key, v.clone());
                    }
                }
                Some(map)
            } else {
                None
            };

        let update = MetadataUpdate {
            title: patch.title.clone(),
            authors: patch.authors.clone(),
            tags,
            series: patch.series.clone(),
            series_index: patch.series_index,
            publisher: patch.publisher.clone(),
            comments: patch.comments.clone(),
            rating: patch.rating,
            languages: patch.languages.clone(),
            identifiers,
        };
        updated.push(lib.set_metadata(book_id, update).await?);
    }
    Ok(updated)
}

/// Apply a regex search-and-replace across `book_ids` for the specified `field`.
///
/// Only books whose field actually changed are updated and included in the returned list.
pub async fn bulk_regex_replace(
    lib: &Library,
    book_ids: &[i64],
    field: BulkTextField,
    pattern: &str,
    replacement: &str,
) -> Result<Vec<BulkReplaceChange>> {
    let re = Regex::new(pattern)
        .map_err(|e| Error::InvalidInput(format!("invalid regex pattern `{pattern}`: {e}")))?;

    let mut changes = Vec::new();
    for &book_id in book_ids {
        let book = lib.get_book(book_id).await?;
        let mut update = MetadataUpdate::default();
        let change = match &field {
            BulkTextField::Title => {
                let after = re.replace_all(&book.title, replacement).into_owned();
                if after == book.title {
                    None
                } else {
                    update.title = Some(after.clone());
                    Some((book.title.clone(), after))
                }
            }
            BulkTextField::Authors => {
                let before = book.authors.join(" & ");
                let new_authors: Vec<String> = book
                    .authors
                    .iter()
                    .map(|a| re.replace_all(a, replacement).trim().to_string())
                    .filter(|a| !a.is_empty())
                    .collect();
                let new_authors = if new_authors.is_empty() {
                    vec!["Unknown".to_string()]
                } else {
                    new_authors
                };
                let after = new_authors.join(" & ");
                if after == before {
                    None
                } else {
                    update.authors = Some(new_authors);
                    Some((before, after))
                }
            }
            BulkTextField::Tags => {
                let before = book.tags.join(", ");
                let new_tags: Vec<String> = book
                    .tags
                    .iter()
                    .map(|t| re.replace_all(t, replacement).trim().to_string())
                    .filter(|t| !t.is_empty())
                    .collect();
                let after = new_tags.join(", ");
                if after == before {
                    None
                } else {
                    update.tags = Some(new_tags);
                    Some((before, after))
                }
            }
            BulkTextField::Series => {
                let before = book.series.clone().unwrap_or_default();
                let after = re
                    .replace_all(&before, replacement)
                    .trim()
                    .to_string();
                if after == before {
                    None
                } else {
                    let next = if after.is_empty() {
                        None
                    } else {
                        Some(after.clone())
                    };
                    update.series = Some(next);
                    Some((before, after))
                }
            }
            BulkTextField::Publisher => {
                let before = book.publisher.clone().unwrap_or_default();
                let after = re
                    .replace_all(&before, replacement)
                    .trim()
                    .to_string();
                if after == before {
                    None
                } else {
                    let next = if after.is_empty() {
                        None
                    } else {
                        Some(after.clone())
                    };
                    update.publisher = Some(next);
                    Some((before, after))
                }
            }
            BulkTextField::Comments => {
                let before = book.comments.clone().unwrap_or_default();
                let after = re.replace_all(&before, replacement).into_owned();
                if after == before {
                    None
                } else {
                    let next = if after.trim().is_empty() {
                        None
                    } else {
                        Some(after.clone())
                    };
                    update.comments = Some(next);
                    Some((before, after))
                }
            }
            BulkTextField::Identifier(key) => {
                let key_norm = key.trim().to_ascii_lowercase();
                let before = book.identifiers.get(&key_norm).cloned().unwrap_or_default();
                if !book.identifiers.contains_key(&key_norm) {
                    None
                } else {
                    let after = re
                        .replace_all(&before, replacement)
                        .trim()
                        .to_string();
                    if after == before {
                        None
                    } else {
                        let mut ids = book.identifiers.clone();
                        if after.is_empty() {
                            ids.remove(&key_norm);
                        } else {
                            ids.insert(key_norm, after.clone());
                        }
                        update.identifiers = Some(ids);
                        Some((before, after))
                    }
                }
            }
        };

        if let Some((before, after)) = change {
            lib.set_metadata(book_id, update).await?;
            changes.push(BulkReplaceChange {
                book_id,
                before,
                after,
            });
        }
    }
    Ok(changes)
}

/// Reason why a group of books was flagged as duplicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicateKind {
    Isbn,
    TitleAuthor,
    FormatSha256,
}

/// Group of two or more books sharing an exact ISBN, normalized title+author,
/// or identical format file SHA-256 hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateGroup {
    pub kind: DuplicateKind,
    pub key: String,
    pub book_ids: Vec<i64>,
}

/// Scan the library for duplicate books by exact ISBN, normalized title+author,
/// and identical format file SHA-256 hash.
pub async fn find_duplicates(lib: &Library) -> Result<Vec<DuplicateGroup>> {
    let books = lib.list_books().await?;

    let mut by_isbn: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
    let mut by_title_author: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
    let mut by_sha256: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();

    for book in &books {
        if let Some(isbn) = book.identifiers.get("isbn") {
            let norm = normalize_isbn(isbn);
            if !norm.is_empty() {
                by_isbn.entry(norm).or_default().insert(book.id);
            }
        }

        let norm_title = normalize_key_text(&book.title);
        let mut norm_authors: Vec<String> = book
            .authors
            .iter()
            .map(|a| normalize_key_text(a))
            .filter(|a| !a.is_empty())
            .collect();
        norm_authors.sort();
        if !norm_title.is_empty() {
            let key = format!("{norm_title}|{}", norm_authors.join(","));
            by_title_author.entry(key).or_default().insert(book.id);
        }

        for fmt in &book.formats {
            if let Ok(digest) = sha256_file_hex(&fmt.path) {
                by_sha256.entry(digest).or_default().insert(book.id);
            }
        }
    }

    let mut groups = Vec::new();
    for (key, ids) in by_isbn {
        if ids.len() >= 2 {
            groups.push(DuplicateGroup {
                kind: DuplicateKind::Isbn,
                key,
                book_ids: ids.into_iter().collect(),
            });
        }
    }
    for (key, ids) in by_title_author {
        if ids.len() >= 2 {
            groups.push(DuplicateGroup {
                kind: DuplicateKind::TitleAuthor,
                key,
                book_ids: ids.into_iter().collect(),
            });
        }
    }
    for (key, ids) in by_sha256 {
        if ids.len() >= 2 {
            groups.push(DuplicateGroup {
                kind: DuplicateKind::FormatSha256,
                key,
                book_ids: ids.into_iter().collect(),
            });
        }
    }

    Ok(groups)
}

fn normalize_isbn(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_uppercase())
        .collect()
}

fn normalize_key_text(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    for ch in raw.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if !prev_space && !out.is_empty() {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

fn sha256_file_hex(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let bytes = hasher.finalize();
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}

/// Render a Calibre save-to-disk path template for `book`.
///
/// Supported placeholders:
/// - `{title}`
/// - `{author}` (first author or `Unknown`)
/// - `{authors}` (all authors joined by ` & `)
/// - `{author_sort}`
/// - `{series}`
/// - `{series_index}` (e.g. `1` or `1.5`)
/// - `{series_index:02d}` (and any `:0Nd` zero-padded integer width)
/// - `{id}` (also supports `:0Nd`)
/// - `{pubdate}` (YYYY-MM-DD prefix if present)
/// - `{tags}` (tags joined by `, `)
///
/// Each substituted value is sanitized into a safe filename component so path
/// separators and illegal characters cannot escape the destination directory.
/// Template `/` separators are preserved and empty/`.`/`..` segments are dropped.
pub fn format_save_template(template: &str, book: &BookRecord) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut chars = template.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '{' {
            let mut token = String::new();
            let mut closed = false;
            for inner in chars.by_ref() {
                if inner == '}' {
                    closed = true;
                    break;
                }
                token.push(inner);
            }
            if !closed {
                out.push('{');
                out.push_str(&token);
                break;
            }
            let (name, fmt_spec) = match token.split_once(':') {
                Some((n, f)) => (n.trim(), Some(f.trim())),
                None => (token.trim(), None),
            };
            let raw_val = resolve_template_field(name, fmt_spec, book);
            if raw_val.is_empty() {
                continue;
            }
            out.push_str(&sanitize_component(&raw_val));
        } else {
            out.push(ch);
        }
    }

    // Normalize path segments, removing empty segments and any traversal (`..` / `.`).
    let segments: Vec<String> = out
        .split(['/', '\\'])
        .map(|seg| seg.trim().trim_end_matches(['.', ' ']).to_string())
        .filter(|seg| !seg.is_empty() && seg != "." && seg != "..")
        .collect();

    if segments.is_empty() {
        sanitize_component(&book.title)
    } else {
        segments.join("/")
    }
}

fn resolve_template_field(name: &str, fmt_spec: Option<&str>, book: &BookRecord) -> String {
    match name {
        "title" => book.title.clone(),
        "author" => book
            .authors
            .first()
            .cloned()
            .unwrap_or_else(|| "Unknown".to_string()),
        "authors" => {
            if book.authors.is_empty() {
                "Unknown".to_string()
            } else {
                book.authors.join(" & ")
            }
        }
        "author_sort" => book.author_sort.clone().unwrap_or_else(|| {
            book.authors
                .first()
                .cloned()
                .unwrap_or_else(|| "Unknown".to_string())
        }),
        "series" => book.series.clone().unwrap_or_default(),
        "series_index" => format_numeric_field(book.series_index, fmt_spec),
        "id" => format_int_field(book.id, fmt_spec),
        "pubdate" => book
            .pubdate
            .as_deref()
            .map(|d| d.split(['T', ' ']).next().unwrap_or(d).to_string())
            .unwrap_or_default(),
        "tags" => book.tags.join(", "),
        _ => String::new(),
    }
}

fn format_numeric_field(val: f64, fmt_spec: Option<&str>) -> String {
    if let Some(width) = parse_zero_pad_int_width(fmt_spec) {
        if (val - val.round()).abs() < 1e-6 {
            return format!("{:0width$}", val.round() as i64, width = width);
        }
        let int_part = val.trunc() as i64;
        let frac = format!("{val}").split_once('.').map(|(_, f)| f.to_string()).unwrap_or_default();
        return format!("{:0width$}.{frac}", int_part, width = width);
    }
    if (val - val.round()).abs() < 1e-6 {
        format!("{}", val.round() as i64)
    } else {
        format!("{val}")
    }
}

fn format_int_field(val: i64, fmt_spec: Option<&str>) -> String {
    if let Some(width) = parse_zero_pad_int_width(fmt_spec) {
        format!("{val:0width$}")
    } else {
        val.to_string()
    }
}

fn parse_zero_pad_int_width(fmt_spec: Option<&str>) -> Option<usize> {
    let spec = fmt_spec?.trim();
    let inner = spec.strip_suffix('d')?;
    let digits = inner.strip_prefix('0').unwrap_or(inner);
    digits.parse::<usize>().ok().filter(|&w| w > 0 && w <= 20)
}

fn sanitize_component(value: &str) -> String {
    let cleaned = ascii_filename(value)
        .replace(['/', '\\'], "_")
        .replace("..", "_");
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "Unknown".to_string()
    } else {
        trimmed.to_string()
    }
}
