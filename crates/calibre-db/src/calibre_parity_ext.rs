//! Upstream Calibre 9.17 parity extensions built strictly on typed SeaORM 2.0 APIs.
//!
//! Covers:
//! - Saved Searches CRUD (`preferences["saved_searches"]`)
//! - Tag Browser Tree (9 built-in categories + custom columns with exact counts)
//! - Tag Mapper & Author Mapper (rename, regex replace, split, capitalize, remove)
//! - Find Similar Books, Mark/Pin Books, Pick Random Book
//! - Library Check & Repair (`LibraryHealthReport` incl. extra files & orphan folders)
//! - Copy-to-Library (metadata, formats, cover, custom columns)
//! - Catalog Exporter (`CSV`, `BibTeX`, `XML`, pure-Rust `EPUB`)
//! - Calibre Template Evaluator (`SafeFormat` core functions + `program: strcat(...)`)

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::custom_columns::{CustomColumn, CustomColumnValue};
use crate::error::{Error, Result};
use crate::library::{BookRecord, Library, MetadataUpdate, NewBook};

const MARKED_BOOKS_PREF_KEY: &str = "calibre_rs_marked_books";

// ---------------------------------------------------------------------------
// Saved Searches CRUD
// ---------------------------------------------------------------------------

/// List all saved searches stored in `preferences["saved_searches"]`.
pub async fn list_saved_searches(lib: &Library) -> Result<BTreeMap<String, String>> {
    lib.list_saved_searches().await
}

/// Create or update a saved search (validating search syntax before persisting).
pub async fn save_search(lib: &Library, name: &str, query: &str) -> Result<()> {
    lib.set_saved_search(name, query).await
}

/// Delete a saved search by name, returning `true` if it existed.
pub async fn delete_saved_search(lib: &Library, name: &str) -> Result<bool> {
    lib.delete_saved_search(name).await
}

// ---------------------------------------------------------------------------
// Tag Browser Tree
// ---------------------------------------------------------------------------

/// Single item row inside a [`TagBrowserCategory`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagBrowserItem {
    pub name: String,
    pub value: String,
    pub count: usize,
    pub search_query: String,
}

/// Aggregated category group for Calibre's Tag Browser sidebar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagBrowserCategory {
    pub key: String,
    pub label: String,
    pub is_custom: bool,
    pub items: Vec<TagBrowserItem>,
}

fn sorted_items(counts: BTreeMap<String, (usize, String)>) -> Vec<TagBrowserItem> {
    counts
        .into_iter()
        .map(|(value, (count, search_query))| TagBrowserItem {
            name: value.clone(),
            value,
            count,
            search_query,
        })
        .collect()
}

fn inc(map: &mut BTreeMap<String, (usize, String)>, key: String, query: String) {
    let entry = map.entry(key).or_insert((0, query));
    entry.0 += 1;
}

/// Build Calibre's Tag Browser tree containing all 9 built-in categories
/// (`authors`, `languages`, `series`, `formats`, `publisher`, `rating`, `tags`,
/// `identifiers`, `news`) plus any custom columns with exact book counts.
pub async fn build_tag_browser_tree(lib: &Library) -> Result<Vec<TagBrowserCategory>> {
    let books = lib.list_books().await?;

    let mut authors_map = BTreeMap::new();
    let mut languages_map = BTreeMap::new();
    let mut series_map = BTreeMap::new();
    let mut formats_map = BTreeMap::new();
    let mut publisher_map = BTreeMap::new();
    let mut rating_map = BTreeMap::new();
    let mut tags_map = BTreeMap::new();
    let mut identifiers_map = BTreeMap::new();
    let mut news_map = BTreeMap::new();

    for book in &books {
        for author in &book.authors {
            let q = format!("author:=\"{}\"", escape_query_val(author));
            inc(&mut authors_map, author.clone(), q);
        }
        for lang in &book.languages {
            let q = format!("languages:=\"{}\"", escape_query_val(lang));
            inc(&mut languages_map, lang.clone(), q);
        }
        if let Some(ref s) = book.series
            && !s.trim().is_empty()
        {
            let q = format!("series:=\"{}\"", escape_query_val(s));
            inc(&mut series_map, s.clone(), q);
        }
        for fmt in &book.formats {
            let upper = fmt.format.to_ascii_uppercase();
            let q = format!("formats:={upper}");
            inc(&mut formats_map, upper, q);
        }
        if let Some(ref pub_name) = book.publisher
            && !pub_name.trim().is_empty()
        {
            let q = format!("publisher:=\"{}\"", escape_query_val(pub_name));
            inc(&mut publisher_map, pub_name.clone(), q);
        }
        if let Some(r) = book.rating
            && r > 0
        {
            let label = format!("{r}");
            let q = format!("rating:={r}");
            inc(&mut rating_map, label, q);
        }
        let mut is_news = false;
        for tag in &book.tags {
            let q = format!("tag:=\"{}\"", escape_query_val(tag));
            inc(&mut tags_map, tag.clone(), q);
            if tag.eq_ignore_ascii_case("news") {
                is_news = true;
            }
        }
        if is_news {
            inc(&mut news_map, "News".to_string(), "tag:=News".to_string());
        }
        for kind in book.identifiers.keys() {
            let k = kind.to_ascii_lowercase();
            let q = format!("identifiers:{k}:");
            inc(&mut identifiers_map, k, q);
        }
    }

    let mut categories = vec![
        TagBrowserCategory {
            key: "authors".to_string(),
            label: "Authors".to_string(),
            is_custom: false,
            items: sorted_items(authors_map),
        },
        TagBrowserCategory {
            key: "languages".to_string(),
            label: "Languages".to_string(),
            is_custom: false,
            items: sorted_items(languages_map),
        },
        TagBrowserCategory {
            key: "series".to_string(),
            label: "Series".to_string(),
            is_custom: false,
            items: sorted_items(series_map),
        },
        TagBrowserCategory {
            key: "formats".to_string(),
            label: "Formats".to_string(),
            is_custom: false,
            items: sorted_items(formats_map),
        },
        TagBrowserCategory {
            key: "publisher".to_string(),
            label: "Publishers".to_string(),
            is_custom: false,
            items: sorted_items(publisher_map),
        },
        TagBrowserCategory {
            key: "rating".to_string(),
            label: "Ratings".to_string(),
            is_custom: false,
            items: sorted_items(rating_map),
        },
        TagBrowserCategory {
            key: "tags".to_string(),
            label: "Tags".to_string(),
            is_custom: false,
            items: sorted_items(tags_map),
        },
        TagBrowserCategory {
            key: "identifiers".to_string(),
            label: "Identifiers".to_string(),
            is_custom: false,
            items: sorted_items(identifiers_map),
        },
        TagBrowserCategory {
            key: "news".to_string(),
            label: "News".to_string(),
            is_custom: false,
            items: sorted_items(news_map),
        },
    ];

    // Include custom columns with exact counts.
    let custom_cols = lib.list_custom_columns().await?;
    for col in custom_cols {
        if col.mark_for_delete {
            continue;
        }
        let values_by_book = lib.get_custom_values(&col.label).await?;
        let mut counts = BTreeMap::new();
        for book in &books {
            let Some(val) = values_by_book.get(&book.id) else {
                continue;
            };
            match val {
                CustomColumnValue::Null => {}
                CustomColumnValue::Text(s) => {
                    if !s.trim().is_empty() {
                        inc(
                            &mut counts,
                            s.clone(),
                            format!("#{}:\"{}\"", col.label, escape_query_val(s)),
                        );
                    }
                }
                CustomColumnValue::Multiple(items) => {
                    for item in items {
                        if !item.trim().is_empty() {
                            inc(
                                &mut counts,
                                item.clone(),
                                format!("#{}:\"{}\"", col.label, escape_query_val(item)),
                            );
                        }
                    }
                }
                CustomColumnValue::Int(n) => {
                    let s = n.to_string();
                    inc(&mut counts, s.clone(), format!("#{}:={s}", col.label));
                }
                CustomColumnValue::Float(f) => {
                    let s = format!("{f}");
                    inc(&mut counts, s.clone(), format!("#{}:={s}", col.label));
                }
                CustomColumnValue::Bool(b) => {
                    let s = if *b { "Yes" } else { "No" }.to_string();
                    inc(&mut counts, s, format!("#{}:{b}", col.label));
                }
                CustomColumnValue::DateTime(dt) => {
                    if !dt.trim().is_empty() {
                        inc(&mut counts, dt.clone(), format!("#{}:={dt}", col.label));
                    }
                }
                CustomColumnValue::Series { name, .. } => {
                    if !name.trim().is_empty() {
                        inc(
                            &mut counts,
                            name.clone(),
                            format!("#{}:\"{}\"", col.label, escape_query_val(name)),
                        );
                    }
                }
                CustomColumnValue::Rating(r) => {
                    let s = r.to_string();
                    inc(&mut counts, s.clone(), format!("#{}:={s}", col.label));
                }
            }
        }
        categories.push(TagBrowserCategory {
            key: format!("#{}", col.label),
            label: col.name,
            is_custom: true,
            items: sorted_items(counts),
        });
    }

    Ok(categories)
}

fn escape_query_val(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

// ---------------------------------------------------------------------------
// Tag Mapper & Author Mapper
// ---------------------------------------------------------------------------

/// Action performed by a [`MapperRule`] when its pattern matches a tag or author.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MapperAction {
    Rename,
    RegexReplace,
    Split,
    Capitalize,
    Remove,
}

/// Rule-based transformation applied by [`apply_tag_mapper`] or [`apply_author_mapper`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapperRule {
    pub match_pattern: String,
    #[serde(default)]
    pub is_regex: bool,
    pub action: MapperAction,
    #[serde(default)]
    pub replacement: String,
    #[serde(default)]
    pub delimiter: Option<String>,
    #[serde(default)]
    pub case_sensitive: bool,
}

impl MapperRule {
    fn compile_matcher(&self) -> Result<Option<Regex>> {
        if self.is_regex || self.action == MapperAction::RegexReplace {
            let pat = if self.case_sensitive {
                self.match_pattern.clone()
            } else {
                format!("(?i){}", self.match_pattern)
            };
            let re = Regex::new(&pat)
                .map_err(|e| Error::InvalidInput(format!("invalid mapper regex '{pat}': {e}")))?;
            Ok(Some(re))
        } else {
            Ok(None)
        }
    }

    fn matches(&self, value: &str, compiled: Option<&Regex>) -> bool {
        if let Some(re) = compiled {
            re.is_match(value)
        } else if self.match_pattern.is_empty() {
            true
        } else if self.case_sensitive {
            value == self.match_pattern
        } else {
            value.eq_ignore_ascii_case(&self.match_pattern)
        }
    }
}

/// Pure preview helper computing mapped tag or author values for a single book.
pub fn transform_mapper_values(values: &[String], rules: &[MapperRule]) -> Result<Vec<String>> {
    let compiled: Vec<Option<Regex>> = rules
        .iter()
        .map(MapperRule::compile_matcher)
        .collect::<Result<Vec<_>>>()?;

    let mut current: Vec<String> = values.to_vec();
    for (rule, re) in rules.iter().zip(compiled.iter()) {
        let mut next: Vec<String> = Vec::with_capacity(current.len());
        for val in current {
            if !rule.matches(&val, re.as_ref()) {
                next.push(val);
                continue;
            }
            match rule.action {
                MapperAction::Rename => {
                    let trimmed = rule.replacement.trim();
                    if !trimmed.is_empty() {
                        next.push(trimmed.to_string());
                    }
                }
                MapperAction::RegexReplace => {
                    if let Some(regex) = re.as_ref() {
                        let replaced = regex.replace_all(&val, rule.replacement.as_str());
                        let trimmed = replaced.trim();
                        if !trimmed.is_empty() {
                            next.push(trimmed.to_string());
                        }
                    } else {
                        next.push(val);
                    }
                }
                MapperAction::Split => {
                    let delim = rule.delimiter.as_deref().unwrap_or("/");
                    if delim.is_empty() {
                        next.push(val);
                    } else {
                        for part in val.split(delim) {
                            let trimmed = part.trim();
                            if !trimmed.is_empty() {
                                next.push(trimmed.to_string());
                            }
                        }
                    }
                }
                MapperAction::Capitalize => {
                    next.push(capitalize_words(&val));
                }
                MapperAction::Remove => {}
            }
        }
        // Deduplicate preserving first-seen order (case-insensitive).
        let mut seen = HashSet::new();
        let mut deduped = Vec::with_capacity(next.len());
        for item in next {
            if seen.insert(item.to_lowercase()) {
                deduped.push(item);
            }
        }
        current = deduped;
    }
    Ok(current)
}

/// Apply rule-based tag transformations to every book in `lib`.
/// Returns the number of books whose tags changed.
pub async fn apply_tag_mapper(lib: &Library, rules: &[MapperRule]) -> Result<usize> {
    if rules.is_empty() {
        return Ok(0);
    }
    let books = lib.list_books().await?;
    let mut modified = 0usize;
    let mut desired_casing: BTreeMap<String, String> = BTreeMap::new();
    for book in books {
        let mapped = transform_mapper_values(&book.tags, rules)?;
        for tag in &mapped {
            desired_casing.insert(tag.to_lowercase(), tag.clone());
        }
        if mapped != book.tags {
            lib.set_metadata(
                book.id,
                MetadataUpdate {
                    tags: Some(mapped),
                    ..Default::default()
                },
            )
            .await?;
            modified += 1;
        }
    }
    // Calibre's `tags.name` is case-insensitive unique; align stored canonical casing.
    for (lower, desired) in desired_casing {
        let _ = lib.rename_tag(&lower, &desired).await?;
    }
    Ok(modified)
}

/// Apply rule-based author transformations to every book in `lib`.
/// Recomputes `author_sort` automatically and returns the number of books modified.
pub async fn apply_author_mapper(lib: &Library, rules: &[MapperRule]) -> Result<usize> {
    if rules.is_empty() {
        return Ok(0);
    }
    let books = lib.list_books().await?;
    let mut modified = 0usize;
    let mut desired_casing: BTreeMap<String, String> = BTreeMap::new();
    for book in books {
        let mut mapped = transform_mapper_values(&book.authors, rules)?;
        if mapped.is_empty() {
            mapped.push("Unknown".to_string());
        }
        for author in &mapped {
            desired_casing.insert(author.to_lowercase(), author.clone());
        }
        if mapped != book.authors {
            lib.set_metadata(
                book.id,
                MetadataUpdate {
                    authors: Some(mapped),
                    ..Default::default()
                },
            )
            .await?;
            modified += 1;
        }
    }
    // Calibre's `authors.name` is case-insensitive unique; align stored canonical casing.
    for (lower, desired) in desired_casing {
        let _ = lib.rename_author(&lower, &desired).await?;
    }
    Ok(modified)
}

// ---------------------------------------------------------------------------
// Find Similar Books, Mark/Pin Books & Pick Random Book
// ---------------------------------------------------------------------------

/// Find books similar to `book_id`, scored by shared authors, series, tags, and publisher.
pub async fn find_similar_books(
    lib: &Library,
    book_id: i64,
    limit: usize,
) -> Result<Vec<BookRecord>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let target = lib.get_book(book_id).await?;
    let all_books = lib.list_books().await?;

    let target_authors: HashSet<String> =
        target.authors.iter().map(|s| s.to_lowercase()).collect();
    let target_tags: HashSet<String> = target.tags.iter().map(|s| s.to_lowercase()).collect();
    let target_series = target.series.as_deref().map(str::to_lowercase);
    let target_pub = target.publisher.as_deref().map(str::to_lowercase);

    let mut scored: Vec<(i32, BookRecord)> = Vec::new();
    for book in all_books {
        if book.id == book_id {
            continue;
        }
        let mut score = 0i32;
        if let Some(ref ts) = target_series
            && book.series.as_deref().map(str::to_lowercase).as_ref() == Some(ts)
        {
            score += 4;
        }
        for a in &book.authors {
            if target_authors.contains(&a.to_lowercase()) {
                score += 3;
            }
        }
        for t in &book.tags {
            if target_tags.contains(&t.to_lowercase()) {
                score += 2;
            }
        }
        if let Some(ref tp) = target_pub
            && book.publisher.as_deref().map(str::to_lowercase).as_ref() == Some(tp)
        {
            score += 1;
        }
        if score > 0 {
            scored.push((score, book));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    Ok(scored.into_iter().take(limit).map(|(_, b)| b).collect())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct MarkedBooksStore {
    #[serde(default)]
    ids: BTreeMap<i64, String>,
}

/// Read the currently marked/pinned book IDs persisted in `preferences`.
pub async fn marked_book_ids(lib: &Library) -> Result<BTreeSet<i64>> {
    let store = read_marked_store(lib).await?;
    Ok(store.ids.keys().copied().collect())
}

/// Mark (`marked = true`) or unmark (`marked = false`) a set of book IDs.
/// Returns the updated set of marked book IDs.
pub async fn mark_books(
    lib: &Library,
    book_ids: &[i64],
    marked: bool,
    label: Option<&str>,
) -> Result<BTreeSet<i64>> {
    let mut store = read_marked_store(lib).await?;
    let lbl = label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("true")
        .to_string();
    for &id in book_ids {
        if marked {
            store.ids.insert(id, lbl.clone());
        } else {
            store.ids.remove(&id);
        }
    }
    let json = serde_json::to_string(&store)?;
    lib.set_preference(MARKED_BOOKS_PREF_KEY, &json).await?;
    Ok(store.ids.keys().copied().collect())
}

async fn read_marked_store(lib: &Library) -> Result<MarkedBooksStore> {
    match lib.get_preference(MARKED_BOOKS_PREF_KEY).await? {
        Some(raw) if !raw.trim().is_empty() => Ok(serde_json::from_str(&raw)?),
        _ => Ok(MarkedBooksStore::default()),
    }
}

/// Pick a random book from the library (optionally filtered by a Calibre search query).
/// Pass `seed` for deterministic selection in tests; `None` mixes current time.
pub async fn pick_random_book(
    lib: &Library,
    seed: Option<u64>,
    query: Option<&str>,
) -> Result<Option<BookRecord>> {
    let books = match query.map(str::trim).filter(|s| !s.is_empty()) {
        Some(q) => lib.search(q).await?,
        None => lib.list_books().await?,
    };
    if books.is_empty() {
        return Ok(None);
    }
    let raw = seed.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
    });
    // SplitMix64 scramble for even distribution.
    let mut z = raw.wrapping_add(0x9e3779b97f4a7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^= z >> 31;
    let idx = (z as usize) % books.len();
    Ok(books.into_iter().nth(idx))
}

// ---------------------------------------------------------------------------
// Library Check & Repair
// ---------------------------------------------------------------------------

/// Extended library health report extending `IntegrityReport` with extra unindexed
/// files and orphan folders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryHealthReport {
    pub ok: bool,
    pub pragma_integrity: String,
    pub missing_book_dirs: Vec<(i64, PathBuf)>,
    pub missing_format_files: Vec<(i64, String, PathBuf)>,
    pub size_mismatches: Vec<(i64, String, i64, u64)>,
    pub missing_metadata_opf: Vec<(i64, PathBuf)>,
    pub extra_unindexed_files: Vec<PathBuf>,
    pub orphan_folders: Vec<PathBuf>,
    pub orphan_links: Vec<String>,
}

/// Inspect DB integrity, indexed format files, extra unindexed files, and orphan folders.
pub async fn check_library(lib: &Library) -> Result<LibraryHealthReport> {
    let base = lib.check_integrity().await?;
    let all_books = lib.list_books().await?;

    let mut owned_book_dirs: HashSet<PathBuf> = HashSet::new();
    let mut owned_author_dirs: HashSet<PathBuf> = HashSet::new();
    let mut extra_unindexed_files = Vec::new();

    for book in &all_books {
        let rel = Path::new(&book.path);
        let book_dir = canonical_or_raw(lib.root().join(rel));
        owned_book_dirs.insert(book_dir.clone());
        if let Some(parent) = book_dir.parent() {
            owned_author_dirs.insert(parent.to_path_buf());
        }

        if book_dir.is_dir() {
            let mut indexed_files: HashSet<String> = HashSet::new();
            indexed_files.insert("cover.jpg".to_string());
            indexed_files.insert("metadata.opf".to_string());
            for fmt in &book.formats {
                if let Some(fname) = fmt.path.file_name().and_then(|n| n.to_str()) {
                    indexed_files.insert(fname.to_string());
                }
            }
            if let Ok(entries) = fs::read_dir(&book_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_file()
                        && let Some(name) = path.file_name().and_then(|n| n.to_str())
                        && !indexed_files.contains(name)
                    {
                        extra_unindexed_files.push(path);
                    }
                }
            }
        }
    }

    let mut orphan_folders = Vec::new();
    if let Ok(author_entries) = fs::read_dir(lib.root()) {
        for author_entry in author_entries.flatten() {
            let author_path = author_entry.path();
            if !author_path.is_dir() {
                continue;
            }
            let name = author_entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == ".caltrash" || name == ".calnotes" {
                continue;
            }
            let norm_author = canonical_or_raw(author_path.clone());
            let mut has_child_dir = false;
            if let Ok(book_entries) = fs::read_dir(&author_path) {
                for book_entry in book_entries.flatten() {
                    let book_path = book_entry.path();
                    if !book_path.is_dir() {
                        continue;
                    }
                    has_child_dir = true;
                    let norm_book = canonical_or_raw(book_path.clone());
                    if !owned_book_dirs.contains(&norm_book) {
                        orphan_folders.push(book_path);
                    }
                }
            }
            if !has_child_dir && !owned_author_dirs.contains(&norm_author) {
                orphan_folders.push(author_path);
            }
        }
    }

    extra_unindexed_files.sort();
    orphan_folders.sort();

    let ok = base.ok && extra_unindexed_files.is_empty() && orphan_folders.is_empty();
    Ok(LibraryHealthReport {
        ok,
        pragma_integrity: base.pragma_integrity,
        missing_book_dirs: base.missing_book_dirs,
        missing_format_files: base.missing_format_files,
        size_mismatches: base.size_mismatches,
        missing_metadata_opf: base.missing_metadata_opf,
        extra_unindexed_files,
        orphan_folders,
        orphan_links: base.orphan_links,
    })
}

fn canonical_or_raw(path: PathBuf) -> PathBuf {
    fs::canonicalize(&path).unwrap_or(path)
}

// ---------------------------------------------------------------------------
// Copy-to-Library
// ---------------------------------------------------------------------------

/// Safely copy one or more books (metadata, formats, cover image, custom columns)
/// from `src` to `dst`. Deletes each copied source book when `delete_source` is `true`.
pub async fn copy_books_to_library(
    src: &Library,
    dst: &Library,
    book_ids: &[i64],
    delete_source: bool,
) -> Result<Vec<BookRecord>> {
    let src_cols = src.list_custom_columns().await?;
    let dst_cols = dst.list_custom_columns().await?;
    let mut dst_col_labels: HashSet<String> = dst_cols.iter().map(|c| c.label.clone()).collect();

    // Ensure matching custom column definitions exist in destination library.
    for col in &src_cols {
        if col.mark_for_delete || dst_col_labels.contains(&col.label) {
            continue;
        }
        let created = ensure_custom_column_in_dst(dst, col).await?;
        dst_col_labels.insert(created.label);
    }

    // Preload custom column values keyed by label.
    let mut src_custom_values: Vec<(String, BTreeMap<i64, CustomColumnValue>)> = Vec::new();
    for col in &src_cols {
        if col.mark_for_delete {
            continue;
        }
        src_custom_values.push((col.label.clone(), src.get_custom_values(&col.label).await?));
    }

    let mut copied = Vec::with_capacity(book_ids.len());
    for &book_id in book_ids {
        let book = src.get_book(book_id).await?;
        let format_files: Vec<PathBuf> = book
            .formats
            .iter()
            .filter(|f| f.path.is_file())
            .map(|f| f.path.clone())
            .collect();

        let new_book = NewBook {
            title: book.title.clone(),
            authors: book.authors.clone(),
            tags: book.tags.clone(),
            series: book.series.clone(),
            series_index: Some(book.series_index),
            publisher: book.publisher.clone(),
            comments: book.comments.clone(),
            rating: book.rating,
            languages: book.languages.clone(),
            identifiers: book.identifiers.clone(),
            format_files,
        };

        let created = dst.add_book(new_book).await?;

        if let Some(cover_bytes) = src.get_cover_bytes(book_id).await? {
            let _ = dst.set_cover_bytes(created.id, &cover_bytes).await?;
        }

        for (label, vals) in &src_custom_values {
            if let Some(val) = vals.get(&book_id)
                && !matches!(val, CustomColumnValue::Null)
            {
                dst.set_custom_value(created.id, label, val.clone()).await?;
            }
        }

        let hydrated = dst.get_book(created.id).await?;
        copied.push(hydrated);

        if delete_source {
            src.remove_book(book_id, true).await?;
        }
    }

    Ok(copied)
}

async fn ensure_custom_column_in_dst(dst: &Library, col: &CustomColumn) -> Result<CustomColumn> {
    let display = if col.display.is_null() {
        None
    } else {
        Some(col.display.clone())
    };
    dst.create_custom_column(&col.label, &col.name, &col.datatype, col.is_multiple, display)
        .await
}

// ---------------------------------------------------------------------------
// Catalog Exporters (CSV, BibTeX, XML, pure-Rust EPUB)
// ---------------------------------------------------------------------------

/// Export the entire library catalog as RFC 4180 CSV.
pub async fn export_catalog_csv(lib: &Library) -> Result<String> {
    let books = lib.list_books().await?;
    let mut out = String::from(
        "id,title,authors,author_sort,series,series_index,publisher,rating,languages,tags,formats,identifiers,pubdate,comments\r\n",
    );
    for b in &books {
        let row = [
            b.id.to_string(),
            b.title.clone(),
            b.authors.join(" & "),
            b.author_sort.clone().unwrap_or_default(),
            b.series.clone().unwrap_or_default(),
            format_series_index(b.series_index),
            b.publisher.clone().unwrap_or_default(),
            b.rating.map(|r| r.to_string()).unwrap_or_default(),
            b.languages.join(","),
            b.tags.join(","),
            b.formats
                .iter()
                .map(|f| f.format.as_str())
                .collect::<Vec<_>>()
                .join(","),
            b.identifiers
                .iter()
                .map(|(k, v)| format!("{k}:{v}"))
                .collect::<Vec<_>>()
                .join(","),
            b.pubdate.clone().unwrap_or_default(),
            b.comments.clone().unwrap_or_default(),
        ];
        out.push_str(
            &row.iter()
                .map(|cell| csv_escape(cell))
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push_str("\r\n");
    }
    Ok(out)
}

/// Export the entire library catalog as BibTeX (`.bib`).
pub async fn export_catalog_bibtex(lib: &Library) -> Result<String> {
    let books = lib.list_books().await?;
    let mut out = String::new();
    for b in &books {
        let cite_key = format!("book_{}", b.id);
        out.push_str(&format!("@book{{{cite_key},\n"));
        out.push_str(&format!("  title = {{{}}},\n", bibtex_escape(&b.title)));
        if !b.authors.is_empty() {
            let joined = b
                .authors
                .iter()
                .map(|a| bibtex_escape(a))
                .collect::<Vec<_>>()
                .join(" and ");
            out.push_str(&format!("  author = {{{joined}}},\n"));
        }
        if let Some(ref pub_name) = b.publisher {
            out.push_str(&format!(
                "  publisher = {{{}}},\n",
                bibtex_escape(pub_name)
            ));
        }
        if let Some(ref series) = b.series {
            out.push_str(&format!("  series = {{{}}},\n", bibtex_escape(series)));
            out.push_str(&format!(
                "  number = {{{}}},\n",
                format_series_index(b.series_index)
            ));
        }
        if let Some(year) = extract_year(b.pubdate.as_deref()) {
            out.push_str(&format!("  year = {{{year}}},\n"));
        }
        if let Some(isbn) = b.identifiers.get("isbn") {
            out.push_str(&format!("  isbn = {{{}}},\n", bibtex_escape(isbn)));
        }
        if !b.tags.is_empty() {
            out.push_str(&format!(
                "  keywords = {{{}}},\n",
                bibtex_escape(&b.tags.join(", "))
            ));
        }
        out.push_str("}\n\n");
    }
    Ok(out)
}

/// Export the entire library catalog as well-formed XML.
pub async fn export_catalog_xml(lib: &Library) -> Result<String> {
    let books = lib.list_books().await?;
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<calibredb>\n");
    for b in &books {
        out.push_str("  <record>\n");
        out.push_str(&format!("    <id>{}</id>\n", b.id));
        out.push_str(&format!("    <title>{}</title>\n", xml_escape(&b.title)));
        out.push_str("    <authors>\n");
        for a in &b.authors {
            out.push_str(&format!("      <author>{}</author>\n", xml_escape(a)));
        }
        out.push_str("    </authors>\n");
        if let Some(ref s) = b.series {
            out.push_str(&format!(
                "    <series index=\"{}\">{}</series>\n",
                format_series_index(b.series_index),
                xml_escape(s)
            ));
        }
        if let Some(ref p) = b.publisher {
            out.push_str(&format!(
                "    <publisher>{}</publisher>\n",
                xml_escape(p)
            ));
        }
        if let Some(r) = b.rating {
            out.push_str(&format!("    <rating>{r}</rating>\n"));
        }
        out.push_str("    <tags>\n");
        for t in &b.tags {
            out.push_str(&format!("      <tag>{}</tag>\n", xml_escape(t)));
        }
        out.push_str("    </tags>\n");
        out.push_str("    <formats>\n");
        for f in &b.formats {
            out.push_str(&format!(
                "      <format>{}</format>\n",
                xml_escape(&f.format)
            ));
        }
        out.push_str("    </formats>\n");
        out.push_str("    <identifiers>\n");
        for (k, v) in &b.identifiers {
            out.push_str(&format!(
                "      <identifier type=\"{}\">{}</identifier>\n",
                xml_escape(k),
                xml_escape(v)
            ));
        }
        out.push_str("    </identifiers>\n");
        if let Some(ref c) = b.comments {
            out.push_str(&format!(
                "    <comments>{}</comments>\n",
                xml_escape(c)
            ));
        }
        out.push_str("  </record>\n");
    }
    out.push_str("</calibredb>\n");
    Ok(out)
}

/// Export the entire library catalog as a valid EPUB 3 archive (pure Rust, zero extra crates).
pub async fn export_catalog_epub(lib: &Library, title: &str) -> Result<Vec<u8>> {
    let books = lib.list_books().await?;
    let catalog_title = if title.trim().is_empty() {
        "Calibre Library Catalog"
    } else {
        title.trim()
    };

    let container_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>
"#;

    let content_opf = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:{}</dc:identifier>
    <dc:title>{}</dc:title>
    <dc:language>en</dc:language>
    <dc:creator>calibre-rs</dc:creator>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="catalog" href="catalog.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="catalog"/>
  </spine>
</package>
"#,
        uuid::Uuid::new_v4(),
        xml_escape(catalog_title)
    );

    let nav_xhtml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
  <head><title>{}</title></head>
  <body>
    <nav epub:type="toc">
      <h1>Contents</h1>
      <ol>
        <li><a href="catalog.xhtml">{} ({} books)</a></li>
      </ol>
    </nav>
  </body>
</html>
"#,
        xml_escape(catalog_title),
        xml_escape(catalog_title),
        books.len()
    );

    let mut body = String::new();
    body.push_str(&format!(
        "<h1>{}</h1>\n<p>Total books: {}</p>\n",
        xml_escape(catalog_title),
        books.len()
    ));
    for b in &books {
        body.push_str(&format!(
            "<section id=\"book-{}\"><h2>{}</h2><p><strong>Authors:</strong> {}</p>",
            b.id,
            xml_escape(&b.title),
            xml_escape(&b.authors.join(", "))
        ));
        if let Some(ref s) = b.series {
            body.push_str(&format!(
                "<p><strong>Series:</strong> {} #{}</p>",
                xml_escape(s),
                format_series_index(b.series_index)
            ));
        }
        if !b.tags.is_empty() {
            body.push_str(&format!(
                "<p><strong>Tags:</strong> {}</p>",
                xml_escape(&b.tags.join(", "))
            ));
        }
        if let Some(ref c) = b.comments
            && !c.trim().is_empty()
        {
            body.push_str(&format!("<p>{}</p>", xml_escape(c)));
        }
        body.push_str("</section>\n");
    }
    let catalog_xhtml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
  <head><title>{}</title></head>
  <body>
{body}
  </body>
</html>
"#,
        xml_escape(catalog_title)
    );

    let entries: Vec<(&str, &[u8])> = vec![
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", container_xml.as_bytes()),
        ("OEBPS/content.opf", content_opf.as_bytes()),
        ("OEBPS/nav.xhtml", nav_xhtml.as_bytes()),
        ("OEBPS/catalog.xhtml", catalog_xhtml.as_bytes()),
    ];
    Ok(build_stored_zip(&entries))
}

/// Minimal pure-Rust Stored (method 0) ZIP writer guaranteeing `mimetype` first for EPUB 3.
fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();

    for &(name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(data);
        let size = data.len() as u32;
        let offset = out.len() as u32;

        // Local file header
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method = Stored
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method = Stored
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);

    // End of central directory record
    let count = entries.len() as u16;
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk num
    out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

// ---------------------------------------------------------------------------
// Calibre Template Evaluator (SafeFormat core functions + program: strcat)
// ---------------------------------------------------------------------------

/// Evaluate a Calibre template expression against a [`BookRecord`].
///
/// Supports:
/// - `program: strcat(field("authors"), " :: ", field("title"))`
/// - `{field}`, `{field|pre|post}`, `{field:|pre|post}`
/// - `{field:0>2s}` (zero/char padding spec)
/// - Core functions: `uppercase()`, `lowercase()`, `titlecase()`, `capitalize()`,
///   `shorten(left,middle,right)`, `ifempty(fallback)`, `rating_to_stars(allow_half)`,
///   `re(pattern,replacement)`, `format_date(fmt)`, `strcat(...)`, `list_item(idx,sep)`.
pub fn eval_calibre_template(template: &str, book: &BookRecord) -> String {
    let trimmed = template.trim();
    if let Some(program) = trimmed.strip_prefix("program:") {
        return eval_program_expr(program.trim(), book);
    }

    let mut out = String::with_capacity(template.len());
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            if i + 1 < chars.len() && chars[i + 1] == '{' {
                out.push('{');
                i += 2;
                continue;
            }
            if let Some(end) = find_matching_brace(&chars, i) {
                let expr: String = chars[i + 1..end].iter().collect();
                out.push_str(&eval_placeholder(&expr, book));
                i = end + 1;
                continue;
            }
        } else if chars[i] == '}' && i + 1 < chars.len() && chars[i + 1] == '}' {
            out.push('}');
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn find_matching_brace(chars: &[char], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, &ch) in chars.iter().enumerate().skip(start) {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn eval_program_expr(expr: &str, book: &BookRecord) -> String {
    let trimmed = expr.trim();
    if let Some(inner) = strip_call(trimmed, "strcat") {
        return split_args(inner)
            .into_iter()
            .map(|arg| eval_program_arg(&arg, book))
            .collect::<Vec<_>>()
            .join("");
    }
    if let Some(inner) = strip_call(trimmed, "field") {
        let name = unquote(inner.trim());
        return resolve_field(&name, book);
    }
    unquote(trimmed)
}

fn eval_program_arg(arg: &str, book: &BookRecord) -> String {
    let trimmed = arg.trim();
    if (trimmed.starts_with('"') && trimmed.ends_with('"'))
        || (trimmed.starts_with('\'') && trimmed.ends_with('\''))
    {
        return unquote(trimmed);
    }
    if let Some(inner) = strip_call(trimmed, "field") {
        return resolve_field(&unquote(inner.trim()), book);
    }
    if let Some(inner) = strip_call(trimmed, "strcat") {
        return split_args(inner)
            .into_iter()
            .map(|a| eval_program_arg(&a, book))
            .collect::<Vec<_>>()
            .join("");
    }
    if let Some(inner) = strip_call(trimmed, "uppercase") {
        return eval_program_arg(inner, book).to_uppercase();
    }
    if let Some(inner) = strip_call(trimmed, "lowercase") {
        return eval_program_arg(inner, book).to_lowercase();
    }
    trimmed.to_string()
}

fn eval_placeholder(expr: &str, book: &BookRecord) -> String {
    // Support both `{field:spec}` and `{field|pre|post}`.
    let (field_name, spec) = if let Some((f, s)) = expr.split_once(':') {
        (f.trim(), Some(s))
    } else if let Some((f, rest)) = expr.split_once('|') {
        // Rewrite `{field|pre|post}` as spec `|pre|post`.
        let val = resolve_field(f.trim(), book);
        return apply_prefix_suffix(&val, rest);
    } else {
        (expr.trim(), None)
    };

    let raw = resolve_field(field_name, book);
    let Some(spec) = spec else {
        return raw;
    };

    if let Some(affix) = spec.strip_prefix('|') {
        return apply_prefix_suffix(&raw, affix);
    }

    // Handle optional prefix/suffix appended after a formatter, e.g. `uppercase()|(|)`.
    let (fmt_part, affix_part) = split_top_level_pipe(spec);
    let formatted = apply_formatter(&raw, fmt_part.trim(), book);
    match affix_part {
        Some(affix) => apply_prefix_suffix(&formatted, affix),
        None => formatted,
    }
}

fn split_top_level_pipe(s: &str) -> (&str, Option<&str>) {
    let mut depth = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '|' if depth == 0 => return (&s[..idx], Some(&s[idx + 1..])),
            _ => {}
        }
    }
    (s, None)
}

fn apply_prefix_suffix(val: &str, affix: &str) -> String {
    if val.is_empty() {
        return String::new();
    }
    let (prefix, suffix) = affix.split_once('|').unwrap_or((affix, ""));
    format!("{prefix}{val}{suffix}")
}

fn apply_formatter(val: &str, spec: &str, book: &BookRecord) -> String {
    if spec.is_empty() {
        return val.to_string();
    }

    if strip_call(spec, "uppercase").is_some() {
        return val.to_uppercase();
    }
    if strip_call(spec, "lowercase").is_some() {
        return val.to_lowercase();
    }
    if strip_call(spec, "titlecase").is_some() {
        return capitalize_words(val);
    }
    if strip_call(spec, "capitalize").is_some() {
        let mut chars = val.chars();
        return match chars.next() {
            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase()),
            None => String::new(),
        };
    }
    if let Some(args_str) = strip_call(spec, "ifempty") {
        return if val.trim().is_empty() {
            unquote(args_str.trim())
        } else {
            val.to_string()
        };
    }
    if let Some(args_str) = strip_call(spec, "shorten") {
        let args = split_args(args_str);
        let left: usize = args.first().and_then(|s| s.trim().parse().ok()).unwrap_or(5);
        let mid = args.get(1).map(|s| s.trim()).unwrap_or("-");
        let right: usize = args.get(2).and_then(|s| s.trim().parse().ok()).unwrap_or(5);
        return shorten_text(val, left, mid, right);
    }
    if let Some(args_str) = strip_call(spec, "rating_to_stars") {
        let allow_half = matches!(
            args_str.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        );
        return rating_to_stars(val, allow_half);
    }
    if let Some(args_str) = strip_call(spec, "re") {
        let args = split_args(args_str);
        let pattern = args.first().map(|s| s.as_str()).unwrap_or("");
        let replacement = args.get(1).map(|s| s.as_str()).unwrap_or("");
        return Regex::new(pattern)
            .map(|re| re.replace_all(val, replacement).into_owned())
            .unwrap_or_else(|_| val.to_string());
    }
    if let Some(args_str) = strip_call(spec, "format_date") {
        let fmt = unquote(args_str.trim());
        return format_calibre_date(val, &fmt);
    }
    if let Some(args_str) = strip_call(spec, "strcat") {
        return split_args(args_str)
            .into_iter()
            .map(|a| {
                let t = a.trim();
                if t == "$" {
                    val.to_string()
                } else {
                    eval_program_arg(t, book)
                }
            })
            .collect::<Vec<_>>()
            .join("");
    }
    if let Some(args_str) = strip_call(spec, "list_item") {
        let args = split_args(args_str);
        let idx: isize = args.first().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
        let sep = args
            .get(1)
            .map(|s| unquote(s.trim()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| ",".to_string());
        let items: Vec<&str> = val
            .split(sep.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if items.is_empty() {
            return String::new();
        }
        let target = if idx < 0 {
            items.len() as isize + idx
        } else {
            idx
        };
        return if target >= 0 && (target as usize) < items.len() {
            items[target as usize].to_string()
        } else {
            String::new()
        };
    }

    // Simple Python-like padding format spec, e.g. `0>2s`, `0>3d`.
    if let Some((fill, rest)) = spec.chars().next().zip(Some(&spec[spec.chars().next().map_or(0, char::len_utf8)..]))
        && let Some(width_part) = rest.strip_prefix('>')
    {
        let width_digits: String = width_part
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(width) = width_digits.parse::<usize>() {
            let trimmed_num = val.strip_suffix(".0").unwrap_or(val);
            if trimmed_num.chars().count() < width {
                let pad = fill.to_string().repeat(width - trimmed_num.chars().count());
                return format!("{pad}{trimmed_num}");
            }
            return trimmed_num.to_string();
        }
    }

    val.to_string()
}

fn resolve_field(name: &str, book: &BookRecord) -> String {
    match name.to_ascii_lowercase().as_str() {
        "id" => book.id.to_string(),
        "title" => book.title.clone(),
        "title_sort" | "sort" => book.sort.clone().unwrap_or_else(|| book.title.clone()),
        "authors" | "author" => book.authors.join(" & "),
        "author_sort" => book
            .author_sort
            .clone()
            .unwrap_or_else(|| book.authors.join(" & ")),
        "tags" | "tag" => book.tags.join(", "),
        "series" => book.series.clone().unwrap_or_default(),
        "series_index" => format_series_index(book.series_index),
        "publisher" => book.publisher.clone().unwrap_or_default(),
        "comments" => book.comments.clone().unwrap_or_default(),
        "rating" => book.rating.map(|r| r.to_string()).unwrap_or_default(),
        "languages" | "language" => book.languages.join(", "),
        "formats" => book
            .formats
            .iter()
            .map(|f| f.format.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        "pubdate" => book.pubdate.clone().unwrap_or_default(),
        "timestamp" => book.timestamp.clone().unwrap_or_default(),
        "uuid" => book.uuid.clone().unwrap_or_default(),
        "identifiers" => book
            .identifiers
            .iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join(", "),
        "path" => book.path.clone(),
        _ => String::new(),
    }
}

fn strip_call<'a>(expr: &'a str, name: &str) -> Option<&'a str> {
    let rest = expr.strip_prefix(name)?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('(')?;
    rest.strip_suffix(')')
}

fn split_args(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut depth = 0usize;
    let mut escaped = false;
    for ch in s.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote.is_some() {
            cur.push(ch);
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            cur.push(ch);
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                cur.push(ch);
            }
            '(' => {
                depth += 1;
                cur.push(ch);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(ch);
            }
            ',' if depth == 0 => {
                args.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() || !args.is_empty() {
        args.push(cur.trim().to_string());
    }
    args
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    if let Some(inner) = t.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        return inner.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    if let Some(inner) = t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
        return inner.replace("\\'", "'").replace("\\\\", "\\");
    }
    t.to_string()
}

fn shorten_text(val: &str, left: usize, middle: &str, right: usize) -> String {
    let chars: Vec<char> = val.chars().collect();
    if chars.len() <= left + right + middle.chars().count() {
        return val.to_string();
    }
    let l: String = chars.iter().take(left).collect();
    let r: String = chars.iter().skip(chars.len().saturating_sub(right)).collect();
    format!("{l}{middle}{r}")
}

fn rating_to_stars(val: &str, allow_half: bool) -> String {
    let raw: f64 = match val.trim().parse() {
        Ok(v) => v,
        Err(_) => return String::new(),
    };
    let clamped = raw.clamp(0.0, 10.0);
    let full = (clamped / 2.0).floor() as usize;
    let has_half = allow_half && (clamped % 2.0) >= 1.0;
    let mut out = "★".repeat(full);
    if has_half {
        out.push('½');
    }
    out
}

fn format_calibre_date(val: &str, fmt: &str) -> String {
    let trimmed = val.trim();
    if trimmed.len() < 10 {
        return trimmed.to_string();
    }
    let yyyy = &trimmed[0..4];
    let yy = &trimmed[2..4];
    let mm = &trimmed[5..7];
    let dd = &trimmed[8..10];
    let hh = trimmed.get(11..13).unwrap_or("00");
    let min = trimmed.get(14..16).unwrap_or("00");
    let ss = trimmed.get(17..19).unwrap_or("00");
    fmt.replace("yyyy", yyyy)
        .replace("yy", yy)
        .replace("MM", mm)
        .replace("dd", dd)
        .replace("HH", hh)
        .replace("mm", min)
        .replace("ss", ss)
}

fn capitalize_words(s: &str) -> String {
    s.split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str().to_lowercase()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn format_series_index(idx: f64) -> String {
    if (idx.fract()).abs() < f64::EPSILON {
        format!("{}", idx as i64)
    } else {
        format!("{idx}")
    }
}

fn extract_year(pubdate: Option<&str>) -> Option<&str> {
    let pd = pubdate?.trim();
    if pd.len() >= 4 && !pd.starts_with("0101") && pd[..4].chars().all(|c| c.is_ascii_digit()) {
        Some(&pd[..4])
    } else {
        None
    }
}

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

fn bibtex_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('{', "\\{")
        .replace('}', "\\}")
        .replace('&', "\\&")
        .replace('%', "\\%")
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
