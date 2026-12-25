//! Tier-2 `calibredb-rs` subcommands backed by typed SeaORM 2.0 (`calibre-db`) and `calibre-formats`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use calibre_db::entities::{data, sqlite_master};
use calibre_db::{
    BookRecord, CustomColumn, CustomColumnValue, Library, build_tag_browser_tree, delete_note,
    get_note, list_notes, render_metadata_opf, search_notes, set_note,
};
use calibre_formats::{
    EpubMetadataUpdate, embed_docx_metadata, embed_fb2_metadata, embed_htmlz_metadata,
    embed_txtz_metadata, polish_epub_bytes,
};
use clap::{Args, Subcommand};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{parse_id_list, split_csv};

mod annotations_entity {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "annotations")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub book: i64,
        pub format: String,
        pub user_type: String,
        pub user: String,
        pub timestamp: f64,
        pub annot_id: String,
        pub annot_type: String,
        pub annot_data: String,
        pub searchable_text: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

#[derive(Debug, Clone, Serialize)]
struct AnnotationDto {
    id: i64,
    book: i64,
    format: String,
    user_type: String,
    user: String,
    timestamp: f64,
    annot_id: String,
    annot_type: String,
    annot_data: String,
    searchable_text: String,
}

impl From<annotations_entity::Model> for AnnotationDto {
    fn from(m: annotations_entity::Model) -> Self {
        Self {
            id: m.id,
            book: m.book,
            format: m.format,
            user_type: m.user_type,
            user: m.user,
            timestamp: m.timestamp,
            annot_id: m.annot_id,
            annot_type: m.annot_type,
            annot_data: m.annot_data,
            searchable_text: m.searchable_text,
        }
    }
}

#[derive(Debug, Args)]
pub struct ShowMetadataArgs {
    /// Book ID to inspect.
    pub book_id: i64,
    /// Print metadata as OPF XML.
    #[arg(long = "as-opf")]
    pub as_opf: bool,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    pub for_machine: bool,
}

#[derive(Debug, Args)]
pub struct CustomColumnsArgs {
    /// Show detailed column metadata (datatype, multiple, normalized, display).
    #[arg(short = 'd', long)]
    pub details: bool,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    pub for_machine: bool,
}

#[derive(Debug, Args)]
pub struct AddCustomColumnArgs {
    /// Lookup label (lowercase ASCII letters, digits, underscores; leading `#` optional).
    pub label: String,
    /// Human-readable column heading name.
    pub name: String,
    /// Column datatype (text, int, float, bool, datetime, series, rating, comments, enumeration, composite).
    pub datatype: String,
    /// Allow multiple values per book (supported on `text` and `composite`).
    #[arg(long = "is-multiple")]
    pub is_multiple: bool,
    /// Optional JSON object of display options.
    #[arg(long)]
    pub display: Option<String>,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    pub for_machine: bool,
}

#[derive(Debug, Args)]
pub struct SetCustomArgs {
    /// Custom column label (with or without leading `#`).
    pub column: String,
    /// Book ID to update.
    pub book_id: i64,
    /// Value to set (for `series`: `"Name [1.5]"`; for multiple text: comma-separated; empty/`null` clears).
    #[arg(default_value = "")]
    pub value: String,
    /// Append to existing values on `is_multiple` text columns instead of replacing.
    #[arg(short = 'a', long)]
    pub append: bool,
    /// Clear the custom column value for this book.
    #[arg(long)]
    pub clear: bool,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    pub for_machine: bool,
}

#[derive(Debug, Args)]
pub struct AddFormatArgs {
    /// Book ID to attach the format file to.
    pub book_id: i64,
    /// Path to the format file to attach.
    pub file: PathBuf,
    /// Do not replace an existing format of the same type.
    #[arg(long = "dont-replace")]
    pub dont_replace: bool,
    /// Override format extension (e.g. EPUB, MOBI, HTMLZ).
    #[arg(long = "as-ext")]
    pub as_ext: Option<String>,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    pub for_machine: bool,
}

#[derive(Debug, Args)]
pub struct RemoveFormatArgs {
    /// Book ID whose format should be removed.
    pub book_id: i64,
    /// Format extension to remove (e.g. EPUB, TXT).
    pub fmt: String,
    /// Keep the file on disk and only remove the database record.
    #[arg(long = "keep-files")]
    pub keep_files: bool,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    pub for_machine: bool,
}

#[derive(Debug, Args)]
pub struct ListCategoriesArgs {
    /// Comma-separated category keys to include (e.g. authors,tags,series).
    #[arg(short = 'c', long)]
    pub categories: Option<String>,
    /// Include item counts in plain-text output.
    #[arg(long = "item-count")]
    pub item_count: bool,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    pub for_machine: bool,
}

#[derive(Debug, Args)]
pub struct EmbedMetadataArgs {
    /// Book IDs (`all`, single ID, or Calibre-style list/range like `1,3,5-8`).
    pub ids: String,
    /// Comma-separated format filter (supports epub, kepub, htmlz, txtz, fb2, fbz, docx, docm + refreshes metadata.opf).
    #[arg(long = "only-formats")]
    pub only_formats: Option<String>,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    pub for_machine: bool,
}

#[derive(Debug, Args)]
pub struct FtsSearchArgs {
    /// FTS5 match query string.
    pub query: String,
    /// Use stemmed index (`books_fts_stemmed`) when available.
    #[arg(long)]
    pub stemmed: bool,
    /// Maximum number of hits to return.
    #[arg(long, default_value_t = 25)]
    pub limit: u64,
    /// Also search `annotations_fts` inside `metadata.db`.
    #[arg(long = "include-annotations")]
    pub include_annotations: bool,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    pub for_machine: bool,
}

#[derive(Debug, Args)]
pub struct AnnotationsArgs {
    #[command(subcommand)]
    pub action: Option<AnnotationsAction>,
    /// Filter by book ID when listing without a subcommand.
    #[arg(long = "book-id")]
    pub book_id: Option<i64>,
    /// Filter by format when listing without a subcommand.
    #[arg(long)]
    pub format: Option<String>,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    pub for_machine: bool,
}

#[derive(Debug, Subcommand)]
pub enum AnnotationsAction {
    /// List annotations stored in `metadata.db`.
    List {
        /// Filter by book ID.
        #[arg(long = "book-id")]
        book_id: Option<i64>,
        /// Filter by format (e.g. EPUB, PDF).
        #[arg(long)]
        format: Option<String>,
        /// Emit structured JSON output.
        #[arg(long = "for-machine")]
        for_machine: bool,
    },
    /// Search `annotations_fts` inside `metadata.db`.
    Search {
        /// FTS5 query string.
        query: String,
        /// Maximum number of hits.
        #[arg(long, default_value_t = 25)]
        limit: u64,
        /// Emit structured JSON output.
        #[arg(long = "for-machine")]
        for_machine: bool,
    },
}

#[derive(Debug, Args)]
pub struct VirtualLibrariesArgs {
    /// Create or update a virtual library with this name (requires --query).
    #[arg(long)]
    pub save: Option<String>,
    /// Search expression stored with --save.
    #[arg(long)]
    pub query: Option<String>,
    /// Delete a virtual library by name.
    #[arg(long)]
    pub delete: Option<String>,
    /// Search books inside the named virtual library.
    #[arg(long)]
    pub search: Option<String>,
    /// Optional additional query combined with --search.
    #[arg(long = "extra-query", default_value = "")]
    pub extra_query: String,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    pub for_machine: bool,
}

async fn book_custom_map(
    lib: &Library,
    book_id: i64,
) -> Result<BTreeMap<String, CustomColumnValue>> {
    let mut out = BTreeMap::new();
    for col in lib.list_custom_columns().await? {
        let vals = lib.get_custom_values(&col.label).await?;
        if let Some(v) = vals.get(&book_id) {
            out.insert(format!("#{}", col.label), v.clone());
        }
    }
    Ok(out)
}

pub async fn cmd_show_metadata(lib_path: &Path, args: ShowMetadataArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let book = lib.get_book(args.book_id).await?;
    if args.as_opf {
        print!("{}", render_metadata_opf(&book));
        return Ok(());
    }
    let custom = book_custom_map(&lib, book.id).await?;
    if args.for_machine {
        let mut payload = serde_json::to_value(&book)?;
        if let Value::Object(ref mut map) = payload {
            map.insert("custom_columns".to_string(), serde_json::to_value(&custom)?);
        }
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }

    println!("Title               : {}", book.title);
    if !book.authors.is_empty() {
        println!("Author(s)           : {}", book.authors.join(" & "));
    }
    if let Some(ref pubr) = book.publisher {
        println!("Publisher           : {pubr}");
    }
    if let Some(ref s) = book.series {
        println!("Series              : {s} #{}", book.series_index);
    }
    if !book.tags.is_empty() {
        println!("Tags                : {}", book.tags.join(", "));
    }
    if let Some(r) = book.rating {
        println!("Rating              : {r}");
    }
    if !book.languages.is_empty() {
        println!("Languages           : {}", book.languages.join(", "));
    }
    if !book.identifiers.is_empty() {
        let ids: Vec<String> = book
            .identifiers
            .iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect();
        println!("Identifiers         : {}", ids.join(", "));
    }
    if !book.formats.is_empty() {
        let fmts: Vec<String> = book.formats.iter().map(|f| f.format.clone()).collect();
        println!("Formats             : {}", fmts.join(", "));
    }
    if let Some(ref c) = book.comments {
        println!("Comments            : {c}");
    }
    for (label, val) in custom {
        println!("{label:<20}: {}", format_custom_value(&val));
    }
    Ok(())
}

fn format_custom_value(v: &CustomColumnValue) -> String {
    match v {
        CustomColumnValue::Text(s) | CustomColumnValue::DateTime(s) => s.clone(),
        CustomColumnValue::Multiple(items) => items.join(", "),
        CustomColumnValue::Int(i) | CustomColumnValue::Rating(i) => i.to_string(),
        CustomColumnValue::Float(f) => f.to_string(),
        CustomColumnValue::Bool(b) => b.to_string(),
        CustomColumnValue::Series { name, index } => format!("{name} [{index}]"),
        CustomColumnValue::Null => String::new(),
    }
}

pub async fn cmd_custom_columns(lib_path: &Path, args: CustomColumnsArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let cols = lib.list_custom_columns().await?;
    if args.for_machine {
        println!("{}", serde_json::to_string_pretty(&cols)?);
        return Ok(());
    }
    for col in cols {
        if args.details {
            println!(
                "{} ({}) — name='{}', datatype={}, multiple={}, normalized={}, editable={}",
                col.label, col.id, col.name, col.datatype, col.is_multiple, col.normalized, col.editable
            );
        } else {
            println!("{} ({})", col.label, col.id);
        }
    }
    Ok(())
}

pub async fn cmd_add_custom_column(lib_path: &Path, args: AddCustomColumnArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let display = match args.display.as_deref() {
        Some(raw) => Some(
            serde_json::from_str::<Value>(raw)
                .with_context(|| format!("invalid JSON for --display: {raw}"))?,
        ),
        None => None,
    };
    let col = lib
        .create_custom_column(&args.label, &args.name, &args.datatype, args.is_multiple, display)
        .await?;
    if args.for_machine {
        println!("{}", serde_json::to_string_pretty(&col)?);
    } else {
        println!("Custom column created with id: {} (#{})", col.id, col.label);
    }
    Ok(())
}

fn parse_series_value(raw: &str) -> (String, f64) {
    let trimmed = raw.trim();
    if let Some((name, rest)) = trimmed.rsplit_once('[')
        && let Some(idx_str) = rest.strip_suffix(']')
        && let Ok(index) = idx_str.trim().parse::<f64>()
    {
        return (name.trim().to_string(), index);
    }
    (trimmed.to_string(), 1.0)
}

fn parse_custom_value(
    col: &CustomColumn,
    raw: &str,
    clear: bool,
) -> Result<CustomColumnValue> {
    if clear || raw.trim().is_empty() || raw.trim().eq_ignore_ascii_case("null") {
        return Ok(CustomColumnValue::Null);
    }
    let val = raw.trim();
    match col.datatype.as_str() {
        "int" => Ok(CustomColumnValue::Int(
            val.parse::<i64>()
                .with_context(|| format!("expected integer for #{}, got '{val}'", col.label))?,
        )),
        "rating" => Ok(CustomColumnValue::Rating(
            val.parse::<i64>()
                .with_context(|| format!("expected rating (0..=10) for #{}, got '{val}'", col.label))?,
        )),
        "float" => Ok(CustomColumnValue::Float(
            val.parse::<f64>()
                .with_context(|| format!("expected float for #{}, got '{val}'", col.label))?,
        )),
        "bool" => {
            let b = match val.to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" | "on" => true,
                "false" | "no" | "0" | "off" => false,
                _ => bail!("expected boolean (true/false/yes/no/1/0) for #{}, got '{val}'", col.label),
            };
            Ok(CustomColumnValue::Bool(b))
        }
        "datetime" => Ok(CustomColumnValue::DateTime(val.to_string())),
        "series" => {
            let (name, index) = parse_series_value(val);
            Ok(CustomColumnValue::Series { name, index })
        }
        "text" if col.is_multiple => Ok(CustomColumnValue::Multiple(split_csv(val))),
        _ => Ok(CustomColumnValue::Text(val.to_string())),
    }
}

pub async fn cmd_set_custom(lib_path: &Path, args: SetCustomArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let clean_label = args.column.trim().trim_start_matches('#');
    let cols = lib.list_custom_columns().await?;
    let col = cols
        .iter()
        .find(|c| c.label == clean_label)
        .ok_or_else(|| anyhow::anyhow!("custom column '#{clean_label}' not found"))?;

    let mut parsed = parse_custom_value(col, &args.value, args.clear)?;
    if args.append
        && col.is_multiple
        && let CustomColumnValue::Multiple(ref mut new_items) = parsed
    {
        let existing = lib.get_custom_values(&col.label).await?;
        if let Some(CustomColumnValue::Multiple(prev)) = existing.get(&args.book_id) {
            let mut merged = prev.clone();
            merged.append(new_items);
            *new_items = merged;
        }
    }

    lib.set_custom_value(args.book_id, &col.label, parsed.clone())
        .await?;

    if args.for_machine {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "book_id": args.book_id,
                "column": col.label,
                "value": parsed,
            }))?
        );
    } else {
        println!(
            "Updated #{} on book {} to '{}'",
            col.label,
            args.book_id,
            format_custom_value(&parsed)
        );
    }
    Ok(())
}

pub async fn cmd_add_format(lib_path: &Path, args: AddFormatArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let ext = match args.as_ext.as_deref() {
        Some(e) => e.trim().trim_start_matches('.').to_ascii_uppercase(),
        None => args
            .file
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_uppercase())
            .ok_or_else(|| anyhow::anyhow!("cannot infer format extension from '{}'; pass --as-ext", args.file.display()))?,
    };
    if args.dont_replace {
        let book = lib.get_book(args.book_id).await?;
        if book.formats.iter().any(|f| f.format.eq_ignore_ascii_case(&ext)) {
            bail!("book {} already has format {ext} (--dont-replace)", args.book_id);
        }
    }
    let bytes = fs::read(&args.file)
        .with_context(|| format!("failed to read format file '{}'", args.file.display()))?;
    let info = lib
        .attach_format_bytes(args.book_id, &ext, &bytes, !args.dont_replace)
        .await?;
    if args.for_machine {
        println!("{}", serde_json::to_string_pretty(&info)?);
    } else {
        println!(
            "Added {} format ({} bytes) to book {}: {}",
            info.format,
            info.uncompressed_size,
            args.book_id,
            info.path.display()
        );
    }
    Ok(())
}

pub async fn cmd_remove_format(lib_path: &Path, args: RemoveFormatArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let book = lib.get_book(args.book_id).await?;
    let target_fmt = args.fmt.trim().trim_start_matches('.').to_ascii_uppercase();
    let Some(existing) = book
        .formats
        .iter()
        .find(|f| f.format.eq_ignore_ascii_case(&target_fmt))
        .cloned()
    else {
        bail!("book {} does not have format {target_fmt}", args.book_id);
    };

    data::Entity::delete_many()
        .filter(data::Column::Book.eq(args.book_id))
        .filter(data::Column::Format.eq(&existing.format))
        .exec(lib.db())
        .await?;

    let mut deleted_file = false;
    if !args.keep_files && existing.path.is_file() {
        fs::remove_file(&existing.path)
            .with_context(|| format!("failed to remove format file '{}'", existing.path.display()))?;
        deleted_file = true;
    }

    if args.for_machine {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "book_id": args.book_id,
                "format": existing.format,
                "removed": true,
                "deleted_file": deleted_file,
            }))?
        );
    } else {
        println!("Removed format {} from book {}", existing.format, args.book_id);
    }
    Ok(())
}

pub async fn cmd_list_categories(lib_path: &Path, args: ListCategoriesArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let filter: Option<Vec<String>> = args
        .categories
        .as_deref()
        .map(|raw| split_csv(raw).into_iter().map(|s| s.to_ascii_lowercase()).collect());

    let mut categories = build_tag_browser_tree(&lib).await?;
    if let Some(ref allowed) = filter {
        categories.retain(|c| allowed.iter().any(|k| k == &c.key.to_ascii_lowercase()));
    }

    if args.for_machine {
        println!("{}", serde_json::to_string_pretty(&categories)?);
        return Ok(());
    }
    for cat in categories {
        println!("Category: {} ({})", cat.label, cat.key);
        for item in cat.items {
            if args.item_count {
                println!("  {} ({})", item.name, item.count);
            } else {
                println!("  {}", item.name);
            }
        }
    }
    Ok(())
}

fn epub_meta_from_book(book: &BookRecord) -> EpubMetadataUpdate {
    EpubMetadataUpdate {
        title: Some(book.title.clone()),
        authors: (!book.authors.is_empty()).then(|| book.authors.clone()),
        subjects: (!book.tags.is_empty()).then(|| book.tags.clone()),
        description: book.comments.clone(),
        language: book.languages.first().cloned(),
        publisher: book.publisher.clone(),
        identifier: book
            .identifiers
            .get("isbn")
            .cloned()
            .or_else(|| book.uuid.clone()),
    }
}

pub async fn cmd_embed_metadata(lib_path: &Path, args: EmbedMetadataArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let books = if args.ids.trim().eq_ignore_ascii_case("all") {
        lib.list_books().await?
    } else {
        let ids = parse_id_list(&args.ids)?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(lib.get_book(id).await?);
        }
        out
    };

    let only_formats: Option<Vec<String>> = args
        .only_formats
        .as_deref()
        .map(|s| split_csv(s).into_iter().map(|f| f.to_ascii_uppercase()).collect());
    let mut results = Vec::new();
    for book in &books {
        let opf_path = lib.write_metadata_opf(book.id).await?;
        let cover = lib.get_cover_bytes(book.id).await?;
        let meta = epub_meta_from_book(book);
        let mut embedded_formats = Vec::new();
        for fmt_info in &book.formats {
            let fmt_upper = fmt_info.format.to_ascii_uppercase();
            if let Some(ref allowed) = only_formats
                && !allowed.iter().any(|f| f == &fmt_upper)
            {
                continue;
            }
            let raw = fs::read(&fmt_info.path)?;
            let updated_opt = match fmt_upper.as_str() {
                "EPUB" | "KEPUB" => Some(
                    polish_epub_bytes(&raw, &meta, cover.as_deref()).map_err(|e| {
                        anyhow::anyhow!("{fmt_upper} embed failed for book {}: {e}", book.id)
                    })?,
                ),
                "HTMLZ" => Some(
                    embed_htmlz_metadata(&raw, &meta, cover.as_deref()).map_err(|e| {
                        anyhow::anyhow!("HTMLZ embed failed for book {}: {e}", book.id)
                    })?,
                ),
                "TXTZ" => Some(
                    embed_txtz_metadata(&raw, &meta, cover.as_deref()).map_err(|e| {
                        anyhow::anyhow!("TXTZ embed failed for book {}: {e}", book.id)
                    })?,
                ),
                "FB2" | "FBZ" => Some(
                    embed_fb2_metadata(&raw, &meta, cover.as_deref()).map_err(|e| {
                        anyhow::anyhow!("{fmt_upper} embed failed for book {}: {e}", book.id)
                    })?,
                ),
                "DOCX" | "DOCM" => Some(embed_docx_metadata(&raw, &meta).map_err(|e| {
                    anyhow::anyhow!("{fmt_upper} embed failed for book {}: {e}", book.id)
                })?),
                _ => None,
            };
            if let Some(updated) = updated_opt {
                lib.attach_format_bytes(book.id, &fmt_upper, &updated, true)
                    .await?;
                embedded_formats.push(fmt_upper);
            }
        }
        results.push(json!({
            "book_id": book.id,
            "title": book.title,
            "opf_path": opf_path,
            "embedded_formats": embedded_formats,
        }));
    }

    if args.for_machine {
        println!("{}", serde_json::to_string_pretty(&results)?);
    } else {
        for r in results {
            println!(
                "Embedded metadata for book {} ({})",
                r["book_id"],
                r["title"].as_str().unwrap_or("")
            );
        }
    }
    Ok(())
}

pub async fn cmd_fts_search(lib_path: &Path, args: FtsSearchArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let hits = lib.search_fts(&args.query, args.stemmed, args.limit).await?;
    let annotation_hits = if args.include_annotations {
        lib.search_annotations_fts(&args.query, args.limit).await?
    } else {
        Vec::new()
    };

    if args.for_machine {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "query": args.query,
                "stemmed": args.stemmed,
                "hits": hits,
                "annotation_hits": annotation_hits,
            }))?
        );
        return Ok(());
    }

    if hits.is_empty() && annotation_hits.is_empty() {
        println!("No full-text matches found for '{}'.", args.query);
        return Ok(());
    }
    for hit in hits {
        println!(
            "Book {} [{}]: {}",
            hit.book,
            hit.format,
            hit.snippet.unwrap_or_default()
        );
    }
    for hit in annotation_hits {
        println!(
            "Annotation {} (Book {} [{}]): {}",
            hit.id,
            hit.book,
            hit.format,
            hit.snippet.unwrap_or_default()
        );
    }
    Ok(())
}

pub async fn cmd_annotations(lib_path: &Path, args: AnnotationsArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    match args.action {
        Some(AnnotationsAction::Search {
            query,
            limit,
            for_machine,
        }) => {
            let hits = lib.search_annotations_fts(&query, limit).await?;
            if for_machine || args.for_machine {
                println!("{}", serde_json::to_string_pretty(&hits)?);
            } else if hits.is_empty() {
                println!("No annotation matches found for '{query}'.");
            } else {
                for hit in hits {
                    println!(
                        "Annotation {} (Book {} [{}]): {}",
                        hit.id,
                        hit.book,
                        hit.format,
                        hit.snippet.unwrap_or_default()
                    );
                }
            }
        }
        Some(AnnotationsAction::List {
            book_id,
            format,
            for_machine,
        }) => {
            list_annotations_cmd(&lib, book_id, format.as_deref(), for_machine || args.for_machine)
                .await?;
        }
        None => {
            list_annotations_cmd(&lib, args.book_id, args.format.as_deref(), args.for_machine)
                .await?;
        }
    }
    Ok(())
}

async fn list_annotations_cmd(
    lib: &Library,
    book_id: Option<i64>,
    format: Option<&str>,
    for_machine: bool,
) -> Result<()> {
    let has_table = sqlite_master::Entity::find()
        .filter(sqlite_master::Column::Name.eq("annotations"))
        .one(lib.db())
        .await?
        .is_some();
    if !has_table {
        if for_machine {
            println!("[]");
        } else {
            println!("No annotations table found.");
        }
        return Ok(());
    }

    let mut select = annotations_entity::Entity::find()
        .order_by_asc(annotations_entity::Column::Book)
        .order_by_asc(annotations_entity::Column::Id);
    if let Some(id) = book_id {
        select = select.filter(annotations_entity::Column::Book.eq(id));
    }
    if let Some(fmt) = format {
        select = select.filter(annotations_entity::Column::Format.eq(fmt.to_ascii_uppercase()));
    }
    let rows: Vec<AnnotationDto> = select
        .all(lib.db())
        .await?
        .into_iter()
        .map(AnnotationDto::from)
        .collect();

    if for_machine {
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else if rows.is_empty() {
        println!("No annotations found.");
    } else {
        for a in rows {
            println!(
                "#{} Book {} [{}] ({}) {}",
                a.id, a.book, a.format, a.annot_type, a.searchable_text
            );
        }
    }
    Ok(())
}

pub async fn cmd_virtual_libraries(lib_path: &Path, args: VirtualLibrariesArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    if let Some(ref name) = args.delete {
        let deleted = lib.delete_virtual_library(name).await?;
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "deleted": deleted, "name": name }))?
        );
        return Ok(());
    }
    if let Some(ref name) = args.save {
        let Some(ref query) = args.query else {
            bail!("--query is required with --save");
        };
        lib.set_virtual_library(name, query).await?;
    }
    if let Some(ref name) = args.search {
        let books = lib
            .search_in_virtual_library(name, &args.extra_query)
            .await?;
        if args.for_machine {
            println!("{}", serde_json::to_string_pretty(&books)?);
        } else {
            let ids: Vec<String> = books.iter().map(|b| b.id.to_string()).collect();
            println!("{}", ids.join(","));
        }
        return Ok(());
    }
    let vls = lib.list_virtual_libraries().await?;
    if args.for_machine {
        println!("{}", serde_json::to_string_pretty(&vls)?);
    } else {
        for (name, query) in vls {
            println!("{name}: {query}");
        }
    }
    Ok(())
}

/// Manage category-item notes stored in `.calnotes/notes.db`.
#[derive(Debug, Args)]
pub struct NotesArgs {
    #[command(subcommand)]
    pub action: NotesAction,
}

#[derive(Debug, Subcommand)]
pub enum NotesAction {
    /// List stored notes, optionally filtered by category.
    List {
        /// Optional category filter (e.g. authors, tags, series, publisher).
        #[arg(long)]
        category: Option<String>,
        /// Emit structured JSON output.
        #[arg(long = "for-machine")]
        for_machine: bool,
    },
    /// Retrieve a single note by category and item name.
    Get {
        category: String,
        item: String,
        /// Emit structured JSON output.
        #[arg(long = "for-machine")]
        for_machine: bool,
    },
    /// Create or update a note for a category item.
    Set {
        category: String,
        item: String,
        /// Note document content (plain text, Markdown, or HTML).
        content: String,
        /// Emit structured JSON output.
        #[arg(long = "for-machine")]
        for_machine: bool,
    },
    /// Delete a note by category and item name.
    Delete {
        category: String,
        item: String,
        /// Emit structured JSON output.
        #[arg(long = "for-machine")]
        for_machine: bool,
    },
    /// Search notes full-text across `.calnotes/notes.db`.
    Search {
        query: String,
        /// Optional category filter.
        #[arg(long)]
        category: Option<String>,
        /// Emit structured JSON output.
        #[arg(long = "for-machine")]
        for_machine: bool,
    },
}

pub async fn cmd_notes(lib_path: &Path, args: NotesArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    match args.action {
        NotesAction::List {
            category,
            for_machine,
        } => {
            let notes = list_notes(&lib, category.as_deref()).await?;
            if for_machine {
                println!("{}", serde_json::to_string_pretty(&notes)?);
            } else if notes.is_empty() {
                println!("No notes found.");
            } else {
                for n in notes {
                    println!("[{}] {} — {}", n.category, n.item, n.searchable_text);
                }
            }
        }
        NotesAction::Get {
            category,
            item,
            for_machine,
        } => {
            let note = get_note(&lib, &category, &item).await?;
            if for_machine {
                println!("{}", serde_json::to_string_pretty(&note)?);
            } else if let Some(n) = note {
                println!("{}", n.doc);
            } else {
                bail!("no note found for {category}:{item}");
            }
        }
        NotesAction::Set {
            category,
            item,
            content,
            for_machine,
        } => {
            let note = set_note(&lib, &category, &item, &content).await?;
            if for_machine {
                println!("{}", serde_json::to_string_pretty(&note)?);
            } else {
                println!("Saved note for [{}] {}", note.category, note.item);
            }
        }
        NotesAction::Delete {
            category,
            item,
            for_machine,
        } => {
            let deleted = delete_note(&lib, &category, &item).await?;
            if for_machine {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "deleted": deleted,
                        "category": category,
                        "item": item,
                    }))?
                );
            } else if deleted {
                println!("Deleted note for [{category}] {item}");
            } else {
                println!("No note found for [{category}] {item}");
            }
        }
        NotesAction::Search {
            query,
            category,
            for_machine,
        } => {
            let notes = search_notes(&lib, &query, category.as_deref()).await?;
            if for_machine {
                println!("{}", serde_json::to_string_pretty(&notes)?);
            } else if notes.is_empty() {
                println!("No matching notes found.");
            } else {
                for n in notes {
                    println!("[{}] {} — {}", n.category, n.item, n.searchable_text);
                }
            }
        }
    }
    Ok(())
}
