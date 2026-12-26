//! High-level Calibre `Library` API backed by typed SeaORM 2.0 entities.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use sea_orm::sea_query::{Alias, Expr, ExprTrait, Order, Query};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait,
    FromQueryResult, PaginatorTrait, QueryFilter, QueryOrder, QueryTrait, Set, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::connect::connect_sqlite;
use crate::entities::{
    authors, books, books_authors_link, books_languages_link, books_publishers_link,
    books_ratings_link, books_series_link, books_tags_link, comments, data, identifiers,
    languages, metadata_dirtied, preferences, publishers, ratings, series, sqlite_master, tags,
};
use crate::error::{Error, Result};
use crate::opf::write_opf_atomic;
use crate::schema::init_calibre_schema;
use crate::search::{FtsHit, build_fts5_query, compile_search};
use crate::text::{
    author_to_author_sort, authors_to_sort, construct_file_name, construct_path_name,
    default_pubdate, now_timestamp, title_sort,
};

/// Attached e-book format entry for a book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormatInfo {
    pub format: String,
    pub name: String,
    pub uncompressed_size: i64,
    pub path: PathBuf,
}

/// Complete hydrated metadata snapshot for a Calibre book.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BookRecord {
    pub id: i64,
    pub title: String,
    pub sort: Option<String>,
    pub authors: Vec<String>,
    pub author_sort: Option<String>,
    pub tags: Vec<String>,
    pub series: Option<String>,
    pub series_index: f64,
    pub publisher: Option<String>,
    pub comments: Option<String>,
    #[serde(default)]
    pub rating: Option<i64>,
    #[serde(default)]
    pub languages: Vec<String>,
    pub identifiers: BTreeMap<String, String>,
    pub formats: Vec<FormatInfo>,
    pub path: String,
    pub uuid: Option<String>,
    pub timestamp: Option<String>,
    pub pubdate: Option<String>,
    pub last_modified: String,
    pub has_cover: bool,
}

/// Input specification for [`Library::add_book`].
#[derive(Debug, Clone, Default)]
pub struct NewBook {
    pub title: String,
    pub authors: Vec<String>,
    pub tags: Vec<String>,
    pub series: Option<String>,
    pub series_index: Option<f64>,
    pub publisher: Option<String>,
    pub comments: Option<String>,
    pub rating: Option<i64>,
    pub languages: Vec<String>,
    pub identifiers: BTreeMap<String, String>,
    pub format_files: Vec<PathBuf>,
}

impl NewBook {
    /// Construct a minimal `NewBook` with the given title.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Default::default()
        }
    }
}

/// Partial metadata patch for [`Library::set_metadata`].
#[derive(Debug, Clone, Default)]
pub struct MetadataUpdate {
    pub title: Option<String>,
    pub authors: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub series: Option<Option<String>>,
    pub series_index: Option<f64>,
    pub publisher: Option<Option<String>>,
    pub comments: Option<Option<String>>,
    pub rating: Option<Option<i64>>,
    pub languages: Option<Vec<String>>,
    pub identifiers: Option<BTreeMap<String, String>>,
}

/// Result of [`Library::check_integrity`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrityReport {
    pub ok: bool,
    pub pragma_integrity: String,
    pub missing_book_dirs: Vec<(i64, PathBuf)>,
    pub missing_format_files: Vec<(i64, String, PathBuf)>,
    pub size_mismatches: Vec<(i64, String, i64, u64)>,
    pub missing_metadata_opf: Vec<(i64, PathBuf)>,
    pub orphan_links: Vec<String>,
}

#[derive(Debug, FromQueryResult)]
struct IntegrityCheckRow {
    integrity_check: String,
}

#[derive(Debug, FromQueryResult)]
struct BookTextRow {
    book: i64,
    value: String,
}

#[derive(Debug, FromQueryResult)]
struct BookRatingRow {
    book: i64,
    rating: Option<i64>,
}

/// Pure-Rust handle to a Calibre 9.x library directory (`metadata.db` + book folders).
pub struct Library {
    root: PathBuf,
    db: DatabaseConnection,
}

impl Library {
    /// Open an existing Calibre library directory containing `metadata.db`.
    pub async fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let db_path = root.join("metadata.db");
        if !db_path.is_file() {
            return Err(Error::LibraryNotFound(root));
        }
        let db = connect_sqlite(&db_path, false).await?;
        Ok(Self { root, db })
    }

    /// Create a brand-new Calibre 9.x library directory with an initialized `metadata.db`.
    ///
    /// Fails if `metadata.db` already exists at `root`.
    pub async fn create(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root)?;
        let db_path = root.join("metadata.db");
        if db_path.exists() {
            return Err(Error::InvalidInput(format!(
                "metadata.db already exists at {}",
                db_path.display()
            )));
        }
        let db = connect_sqlite(&db_path, true).await?;
        init_calibre_schema(&db).await?;
        Ok(Self { root, db })
    }

    /// Root directory of this Calibre library.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Borrow the underlying SeaORM [`DatabaseConnection`].
    pub fn db(&self) -> &DatabaseConnection {
        &self.db
    }

    /// List all books ordered by ascending book ID.
    pub async fn list_books(&self) -> Result<Vec<BookRecord>> {
        let rows = books::Entity::find()
            .order_by_asc(books::Column::Id)
            .all(&self.db)
            .await?;
        self.hydrate_books_inner(rows, true).await
    }

    /// Fetch a single book by its Calibre ID.
    pub async fn get_book(&self, book_id: i64) -> Result<BookRecord> {
        let row = books::Entity::find_by_id(book_id)
            .one(&self.db)
            .await?
            .ok_or(Error::BookNotFound(book_id))?;
        let mut hydrated = self.hydrate_books(vec![row]).await?;
        hydrated.pop().ok_or(Error::BookNotFound(book_id))
    }

    /// Search books using Calibre's query syntax compiled to a typed SeaORM `Condition`.
    pub async fn search(&self, query: &str) -> Result<Vec<BookRecord>> {
        let mut select = books::Entity::find().order_by_asc(books::Column::Id);
        if let Some(condition) = compile_search(query)? {
            select = select.filter(condition);
        }
        let rows = select.all(&self.db).await?;
        self.hydrate_books(rows).await
    }

    /// Query `annotations_fts` inside `metadata.db` using `sea-query` and `FromQueryResult`.
    pub async fn search_annotations_fts(&self, query: &str, limit: u64) -> Result<Vec<FtsHit>> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        if !self.has_sqlite_table("annotations_fts").await? {
            return Ok(Vec::new());
        }
        let stmt = build_fts5_query("annotations_fts", query, true, limit);
        let sea_stmt = DbBackend::Sqlite.build(&stmt);
        Ok(FtsHit::find_by_statement(sea_stmt).all(&self.db).await?)
    }

    /// Query Calibre's `full-text-search.db` (`books_fts` or `books_fts_stemmed`) if present.
    ///
    /// Returns an empty list if `full-text-search.db` does not exist in this library.
    pub async fn search_fts(&self, query: &str, stemmed: bool, limit: u64) -> Result<Vec<FtsHit>> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let fts_path = self.root.join("full-text-search.db");
        if !fts_path.is_file() {
            return Ok(Vec::new());
        }
        let fts_db = connect_sqlite(&fts_path, false).await?;
        let table = if stemmed {
            "books_fts_stemmed"
        } else {
            "books_fts"
        };
        let exists = sqlite_master::Entity::find()
            .filter(sqlite_master::Column::Name.eq(table))
            .one(&fts_db)
            .await?
            .is_some();
        if !exists {
            return Ok(Vec::new());
        }
        let stmt = build_fts5_query(table, query, false, limit);
        let sea_stmt = DbBackend::Sqlite.build(&stmt);
        Ok(FtsHit::find_by_statement(sea_stmt).all(&fts_db).await?)
    }

    /// Add a new book record, create its directory, attach any format files, and write `metadata.opf`.
    pub async fn add_book(&self, new_book: NewBook) -> Result<BookRecord> {
        let title = if new_book.title.trim().is_empty() {
            "Unknown".to_string()
        } else {
            new_book.title.trim().to_string()
        };
        let author_list: Vec<String> = if new_book.authors.is_empty() {
            vec!["Unknown".to_string()]
        } else {
            new_book
                .authors
                .into_iter()
                .map(|a| a.trim().to_string())
                .filter(|a| !a.is_empty())
                .collect()
        };
        let author_list = if author_list.is_empty() {
            vec!["Unknown".to_string()]
        } else {
            author_list
        };
        let primary_author = author_list[0].clone();
        let author_sort_val = authors_to_sort(&author_list);
        let sort_val = title_sort(&title);
        let now = now_timestamp();
        let series_index = new_book.series_index.unwrap_or(1.0);

        let txn = self.db.begin().await?;
        let inserted = books::ActiveModel {
            title: Set(title.clone()),
            sort: Set(Some(sort_val)),
            timestamp: Set(Some(now.clone())),
            pubdate: Set(Some(default_pubdate())),
            series_index: Set(series_index),
            author_sort: Set(Some(author_sort_val)),
            path: Set(String::new()),
            uuid: Set(Some(Uuid::new_v4().to_string())),
            has_cover: Set(Some(false)),
            last_modified: Set(now.clone()),
            ..Default::default()
        }
        .insert(&txn)
        .await?;

        let book_id = inserted.id;
        let rel_path = construct_path_name(book_id, &title, &primary_author);
        let mut active: books::ActiveModel = inserted.into();
        active.path = Set(rel_path.clone());
        active.update(&txn).await?;

        sync_authors(&txn, book_id, &author_list).await?;
        if !new_book.tags.is_empty() {
            sync_tags(&txn, book_id, &new_book.tags).await?;
        }
        if let Some(series_name) = new_book.series.as_deref() {
            sync_series(&txn, book_id, Some(series_name)).await?;
        }
        if let Some(pub_name) = new_book.publisher.as_deref() {
            sync_publisher(&txn, book_id, Some(pub_name)).await?;
        }
        if let Some(comment_text) = new_book.comments.as_deref() {
            sync_comments(&txn, book_id, Some(comment_text)).await?;
        }
        if let Some(rating) = new_book.rating {
            sync_rating(&txn, book_id, Some(rating)).await?;
        }
        if !new_book.languages.is_empty() {
            sync_languages(&txn, book_id, &new_book.languages).await?;
        }
        if !new_book.identifiers.is_empty() {
            sync_identifiers(&txn, book_id, &new_book.identifiers).await?;
        }
        txn.commit().await?;

        let book_dir = self.root.join(&rel_path);
        fs::create_dir_all(&book_dir)?;

        for src in &new_book.format_files {
            self.attach_format(book_id, src, None, false).await?;
        }

        let _ = self.write_metadata_opf(book_id).await?;
        self.get_book(book_id).await
    }

    /// Re-insert a previously trashed book record, attempting to preserve its original `id`
    /// when unused, and preserving its `uuid`, `timestamp`, `pubdate`, and `has_cover`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn restore_book_record(
        &self,
        snapshot: &BookRecord,
    ) -> Result<BookRecord> {
        let title = if snapshot.title.trim().is_empty() {
            "Unknown".to_string()
        } else {
            snapshot.title.trim().to_string()
        };
        let author_list: Vec<String> = if snapshot.authors.is_empty() {
            vec!["Unknown".to_string()]
        } else {
            snapshot
                .authors
                .iter()
                .map(|a| a.trim().to_string())
                .filter(|a| !a.is_empty())
                .collect()
        };
        let author_list = if author_list.is_empty() {
            vec!["Unknown".to_string()]
        } else {
            author_list
        };
        let primary_author = author_list[0].clone();
        let author_sort_val = snapshot
            .author_sort
            .clone()
            .unwrap_or_else(|| authors_to_sort(&author_list));
        let sort_val = snapshot.sort.clone().unwrap_or_else(|| title_sort(&title));
        let now = now_timestamp();

        let id_taken = books::Entity::find_by_id(snapshot.id)
            .one(&self.db)
            .await?
            .is_some();

        let txn = self.db.begin().await?;
        let mut active = books::ActiveModel {
            title: Set(title.clone()),
            sort: Set(Some(sort_val)),
            timestamp: Set(snapshot.timestamp.clone().or_else(|| Some(now.clone()))),
            pubdate: Set(snapshot.pubdate.clone().or_else(|| Some(default_pubdate()))),
            series_index: Set(snapshot.series_index),
            author_sort: Set(Some(author_sort_val)),
            path: Set(String::new()),
            uuid: Set(snapshot.uuid.clone().or_else(|| Some(Uuid::new_v4().to_string()))),
            has_cover: Set(Some(snapshot.has_cover)),
            last_modified: Set(now),
            ..Default::default()
        };
        if !id_taken {
            active.id = Set(snapshot.id);
        }
        let inserted = active.insert(&txn).await?;
        let book_id = inserted.id;
        let rel_path = construct_path_name(book_id, &title, &primary_author);
        let mut upd: books::ActiveModel = inserted.into();
        upd.path = Set(rel_path);
        upd.update(&txn).await?;

        sync_authors(&txn, book_id, &author_list).await?;
        if !snapshot.tags.is_empty() {
            sync_tags(&txn, book_id, &snapshot.tags).await?;
        }
        if let Some(series_name) = snapshot.series.as_deref() {
            sync_series(&txn, book_id, Some(series_name)).await?;
        }
        if let Some(pub_name) = snapshot.publisher.as_deref() {
            sync_publisher(&txn, book_id, Some(pub_name)).await?;
        }
        if let Some(comment_text) = snapshot.comments.as_deref() {
            sync_comments(&txn, book_id, Some(comment_text)).await?;
        }
        if let Some(rating) = snapshot.rating {
            sync_rating(&txn, book_id, Some(rating)).await?;
        }
        if !snapshot.languages.is_empty() {
            sync_languages(&txn, book_id, &snapshot.languages).await?;
        }
        if !snapshot.identifiers.is_empty() {
            sync_identifiers(&txn, book_id, &snapshot.identifiers).await?;
        }
        txn.commit().await?;

        self.get_book(book_id).await
    }

    /// Remove a book from `metadata.db`, prune unreferenced metadata rows, and optionally delete files.
    pub async fn remove_book(&self, book_id: i64, delete_files: bool) -> Result<()> {
        let book = books::Entity::find_by_id(book_id)
            .one(&self.db)
            .await?
            .ok_or(Error::BookNotFound(book_id))?;

        let txn = self.db.begin().await?;
        let author_ids: Vec<i64> = books_authors_link::Entity::find()
            .filter(books_authors_link::Column::Book.eq(book_id))
            .all(&txn)
            .await?
            .into_iter()
            .map(|l| l.author)
            .collect();
        let tag_ids: Vec<i64> = books_tags_link::Entity::find()
            .filter(books_tags_link::Column::Book.eq(book_id))
            .all(&txn)
            .await?
            .into_iter()
            .map(|l| l.tag)
            .collect();
        let series_ids: Vec<i64> = books_series_link::Entity::find()
            .filter(books_series_link::Column::Book.eq(book_id))
            .all(&txn)
            .await?
            .into_iter()
            .map(|l| l.series)
            .collect();
        let pub_ids: Vec<i64> = books_publishers_link::Entity::find()
            .filter(books_publishers_link::Column::Book.eq(book_id))
            .all(&txn)
            .await?
            .into_iter()
            .map(|l| l.publisher)
            .collect();
        let lang_ids: Vec<i64> = books_languages_link::Entity::find()
            .filter(books_languages_link::Column::Book.eq(book_id))
            .all(&txn)
            .await?
            .into_iter()
            .map(|l| l.lang_code)
            .collect();

        metadata_dirtied::Entity::delete_many()
            .filter(metadata_dirtied::Column::Book.eq(book_id))
            .exec(&txn)
            .await?;

        // Calibre's `books_delete_trg` cascades deletes on link/data/comments/identifiers tables.
        books::Entity::delete_by_id(book_id).exec(&txn).await?;

        // Prune orphaned metadata rows so DB stays tidy.
        for aid in author_ids {
            let count = books_authors_link::Entity::find()
                .filter(books_authors_link::Column::Author.eq(aid))
                .count(&txn)
                .await?;
            if count == 0 {
                authors::Entity::delete_by_id(aid).exec(&txn).await?;
            }
        }
        for tid in tag_ids {
            let count = books_tags_link::Entity::find()
                .filter(books_tags_link::Column::Tag.eq(tid))
                .count(&txn)
                .await?;
            if count == 0 {
                tags::Entity::delete_by_id(tid).exec(&txn).await?;
            }
        }
        for sid in series_ids {
            let count = books_series_link::Entity::find()
                .filter(books_series_link::Column::Series.eq(sid))
                .count(&txn)
                .await?;
            if count == 0 {
                series::Entity::delete_by_id(sid).exec(&txn).await?;
            }
        }
        for pid in pub_ids {
            let count = books_publishers_link::Entity::find()
                .filter(books_publishers_link::Column::Publisher.eq(pid))
                .count(&txn)
                .await?;
            if count == 0 {
                publishers::Entity::delete_by_id(pid).exec(&txn).await?;
            }
        }
        for lid in lang_ids {
            let count = books_languages_link::Entity::find()
                .filter(books_languages_link::Column::LangCode.eq(lid))
                .count(&txn)
                .await?;
            if count == 0 {
                languages::Entity::delete_by_id(lid).exec(&txn).await?;
            }
        }
        txn.commit().await?;

        if delete_files && !book.path.is_empty() {
            let book_dir = self.root.join(&book.path);
            if book_dir.exists() {
                fs::remove_dir_all(&book_dir)?;
            }
            if let Some(parent) = book_dir.parent()
                && parent != self.root
                    && parent.is_dir()
                    && fs::read_dir(parent)?.next().is_none()
                {
                    let _ = fs::remove_dir(parent);
                }
        }
        Ok(())
    }

    /// Update metadata fields on an existing book and mark `metadata_dirtied`.
    pub async fn set_metadata(&self, book_id: i64, update: MetadataUpdate) -> Result<BookRecord> {
        let book = books::Entity::find_by_id(book_id)
            .one(&self.db)
            .await?
            .ok_or(Error::BookNotFound(book_id))?;

        let txn = self.db.begin().await?;
        let mut active: books::ActiveModel = book.into();
        let mut modified = false;

        if let Some(title) = update.title {
            let title = title.trim().to_string();
            if title.is_empty() {
                return Err(Error::InvalidInput("title cannot be empty".into()));
            }
            active.sort = Set(Some(title_sort(&title)));
            active.title = Set(title);
            modified = true;
        }
        if let Some(series_index) = update.series_index {
            active.series_index = Set(series_index);
            modified = true;
        }
        if let Some(author_list) = update.authors {
            let cleaned: Vec<String> = author_list
                .into_iter()
                .map(|a| a.trim().to_string())
                .filter(|a| !a.is_empty())
                .collect();
            let cleaned = if cleaned.is_empty() {
                vec!["Unknown".to_string()]
            } else {
                cleaned
            };
            active.author_sort = Set(Some(authors_to_sort(&cleaned)));
            sync_authors(&txn, book_id, &cleaned).await?;
            modified = true;
        }
        if let Some(tag_list) = update.tags {
            sync_tags(&txn, book_id, &tag_list).await?;
            modified = true;
        }
        if let Some(series_opt) = update.series {
            sync_series(&txn, book_id, series_opt.as_deref()).await?;
            modified = true;
        }
        if let Some(pub_opt) = update.publisher {
            sync_publisher(&txn, book_id, pub_opt.as_deref()).await?;
            modified = true;
        }
        if let Some(comment_opt) = update.comments {
            sync_comments(&txn, book_id, comment_opt.as_deref()).await?;
            modified = true;
        }
        if let Some(rating_opt) = update.rating {
            sync_rating(&txn, book_id, rating_opt).await?;
            modified = true;
        }
        if let Some(lang_list) = update.languages {
            sync_languages(&txn, book_id, &lang_list).await?;
            modified = true;
        }
        if let Some(ids) = update.identifiers {
            sync_identifiers(&txn, book_id, &ids).await?;
            modified = true;
        }

        if modified {
            active.last_modified = Set(now_timestamp());
            active.update(&txn).await?;
            mark_metadata_dirtied(&txn, book_id).await?;
        }

        txn.commit().await?;
        self.get_book(book_id).await
    }

    /// Attach a format file from disk to a book atomically (temp write + sync + rename).
    ///
    /// Refuses to clobber an existing format or file unless `replace == true`.
    pub async fn attach_format(
        &self,
        book_id: i64,
        source_path: impl AsRef<Path>,
        format: Option<&str>,
        replace: bool,
    ) -> Result<FormatInfo> {
        let source_path = source_path.as_ref();
        let fmt = match format {
            Some(f) => normalize_format(f)?,
            None => {
                let ext = source_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .ok_or_else(|| {
                        Error::InvalidInput(format!(
                            "cannot infer format extension from {}",
                            source_path.display()
                        ))
                    })?;
                normalize_format(ext)?
            }
        };
        let bytes = fs::read(source_path)?;
        self.attach_format_bytes(book_id, &fmt, &bytes, replace)
            .await
    }

    /// Attach format bytes directly to a book atomically (temp write + sync + rename).
    ///
    /// Refuses to clobber an existing format or file unless `replace == true`.
    pub async fn attach_format_bytes(
        &self,
        book_id: i64,
        format: &str,
        bytes: &[u8],
        replace: bool,
    ) -> Result<FormatInfo> {
        let fmt = normalize_format(format)?;
        let ext = fmt.to_ascii_lowercase();
        let book = self.get_book(book_id).await?;
        let primary_author = book
            .authors
            .first()
            .map(String::as_str)
            .unwrap_or("Unknown");
        let base_name = construct_file_name(&book.title, primary_author, ext.len());
        let book_dir = self.root.join(&book.path);
        fs::create_dir_all(&book_dir)?;

        let existing_row = data::Entity::find()
            .filter(data::Column::Book.eq(book_id))
            .filter(
                Expr::expr(sea_orm::sea_query::Func::upper(Expr::col(data::Column::Format)))
                    .eq(fmt.clone()),
            )
            .one(&self.db)
            .await?;

        let dest_name = if let Some(ref row) = existing_row {
            row.name.clone()
        } else {
            base_name
        };
        let dest_path = book_dir.join(format!("{dest_name}.{ext}"));

        if !replace && (existing_row.is_some() || dest_path.exists()) {
            return Err(Error::FormatAlreadyExists {
                book_id,
                format: fmt,
                path: dest_path,
            });
        }

        // Write temp file in the same directory so rename is atomic on the same filesystem.
        let tmp_path = book_dir.join(format!(".{dest_name}.{}.tmp", Uuid::new_v4()));
        {
            let mut file = File::create(&tmp_path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        if let Err(err) = fs::rename(&tmp_path, &dest_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }

        let size = bytes.len() as i64;
        let txn = self.db.begin().await?;
        match existing_row {
            Some(row) => {
                let mut active: data::ActiveModel = row.into();
                active.uncompressed_size = Set(size);
                active.name = Set(dest_name.clone());
                active.update(&txn).await?;
            }
            None => {
                data::ActiveModel {
                    book: Set(book_id),
                    format: Set(fmt.clone()),
                    uncompressed_size: Set(size),
                    name: Set(dest_name.clone()),
                    ..Default::default()
                }
                .insert(&txn)
                .await?;
            }
        }
        txn.commit().await?;

        Ok(FormatInfo {
            format: fmt,
            name: dest_name,
            uncompressed_size: size,
            path: dest_path,
        })
    }

    /// Copy a book's attached format file to `dest_path`.
    pub async fn export_format(
        &self,
        book_id: i64,
        format: &str,
        dest_path: impl AsRef<Path>,
    ) -> Result<PathBuf> {
        let fmt = normalize_format(format)?;
        let book = self.get_book(book_id).await?;
        let info = book
            .formats
            .iter()
            .find(|f| f.format.eq_ignore_ascii_case(&fmt))
            .ok_or_else(|| Error::FormatNotFound {
                book_id,
                format: fmt.clone(),
            })?;
        let dest = dest_path.as_ref().to_path_buf();
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        fs::copy(&info.path, &dest)?;
        Ok(dest)
    }

    /// Write the sidecar `metadata.opf` backup for a book and clear `metadata_dirtied`.
    pub async fn write_metadata_opf(&self, book_id: i64) -> Result<PathBuf> {
        let book = self.get_book(book_id).await?;
        let book_dir = self.root.join(&book.path);
        let opf_path = write_opf_atomic(&book_dir, &book)?;
        metadata_dirtied::Entity::delete_many()
            .filter(metadata_dirtied::Column::Book.eq(book_id))
            .exec(&self.db)
            .await?;
        Ok(opf_path)
    }

    /// Read a key from Calibre's `preferences` table.
    pub async fn get_preference(&self, key: &str) -> Result<Option<String>> {
        Ok(preferences::Entity::find()
            .filter(preferences::Column::Key.eq(key))
            .one(&self.db)
            .await?
            .map(|p| p.val))
    }

    /// Upsert a key/value entry in Calibre's `preferences` table.
    pub async fn set_preference(&self, key: &str, val: &str) -> Result<()> {
        if let Some(existing) = preferences::Entity::find()
            .filter(preferences::Column::Key.eq(key))
            .one(&self.db)
            .await?
        {
            let mut active: preferences::ActiveModel = existing.into();
            active.val = Set(val.to_string());
            active.update(&self.db).await?;
        } else {
            preferences::ActiveModel {
                key: Set(key.to_string()),
                val: Set(val.to_string()),
                ..Default::default()
            }
            .insert(&self.db)
            .await?;
        }
        Ok(())
    }

    /// List Calibre saved searches stored in `preferences["saved_searches"]`.
    pub async fn list_saved_searches(&self) -> Result<BTreeMap<String, String>> {
        self.read_string_map_pref("saved_searches").await
    }

    /// Insert or update a saved search entry in `preferences["saved_searches"]`.
    pub async fn set_saved_search(&self, name: &str, query: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::InvalidInput("saved search name cannot be empty".into()));
        }
        let _ = compile_search(query)?;
        let mut map = self.list_saved_searches().await?;
        map.insert(name.to_string(), query.to_string());
        self.write_string_map_pref("saved_searches", &map).await
    }

    /// Remove a saved search entry; returns `true` if it existed.
    pub async fn delete_saved_search(&self, name: &str) -> Result<bool> {
        let mut map = self.list_saved_searches().await?;
        let removed = map.remove(name.trim()).is_some();
        if removed {
            self.write_string_map_pref("saved_searches", &map).await?;
        }
        Ok(removed)
    }

    /// List Calibre virtual libraries stored in `preferences["virtual_libraries"]`.
    pub async fn list_virtual_libraries(&self) -> Result<BTreeMap<String, String>> {
        self.read_string_map_pref("virtual_libraries").await
    }

    /// Insert or update a virtual library definition in `preferences["virtual_libraries"]`.
    pub async fn set_virtual_library(&self, name: &str, query: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::InvalidInput("virtual library name cannot be empty".into()));
        }
        let _ = compile_search(query)?;
        let mut map = self.list_virtual_libraries().await?;
        map.insert(name.to_string(), query.to_string());
        self.write_string_map_pref("virtual_libraries", &map).await
    }

    /// Remove a virtual library definition; returns `true` if it existed.
    pub async fn delete_virtual_library(&self, name: &str) -> Result<bool> {
        let mut map = self.list_virtual_libraries().await?;
        let removed = map.remove(name.trim()).is_some();
        if removed {
            self.write_string_map_pref("virtual_libraries", &map).await?;
        }
        Ok(removed)
    }

    /// Execute `query` restricted to the named virtual library.
    pub async fn search_in_virtual_library(
        &self,
        vl_name: &str,
        query: &str,
    ) -> Result<Vec<BookRecord>> {
        let vls = self.list_virtual_libraries().await?;
        let vl_query = vls.get(vl_name.trim()).ok_or_else(|| {
            Error::InvalidInput(format!("virtual library '{vl_name}' not found"))
        })?;
        let mut cond = sea_orm::sea_query::Condition::all();
        if let Some(vl_cond) = compile_search(vl_query)? {
            cond = cond.add(vl_cond);
        }
        if let Some(q_cond) = compile_search(query)? {
            cond = cond.add(q_cond);
        }
        let rows = books::Entity::find()
            .filter(cond)
            .order_by_asc(books::Column::Id)
            .all(&self.db)
            .await?;
        self.hydrate_books(rows).await
    }

    /// Atomically write `cover.jpg` into the book's folder and set `books.has_cover = 1`.
    pub async fn set_cover_bytes(&self, book_id: i64, bytes: &[u8]) -> Result<PathBuf> {
        let book = books::Entity::find_by_id(book_id)
            .one(&self.db)
            .await?
            .ok_or(Error::BookNotFound(book_id))?;
        let book_dir = self.root.join(&book.path);
        fs::create_dir_all(&book_dir)?;
        let dest_path = book_dir.join("cover.jpg");
        let tmp_path = book_dir.join(format!(".cover.{}.tmp", Uuid::new_v4()));
        {
            let mut f = File::create(&tmp_path)?;
            f.write_all(bytes)?;
            f.sync_all()?;
        }
        if let Err(err) = fs::rename(&tmp_path, &dest_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        let txn = self.db.begin().await?;
        let mut active: books::ActiveModel = book.into();
        active.has_cover = Set(Some(true));
        active.last_modified = Set(now_timestamp());
        active.update(&txn).await?;
        mark_metadata_dirtied(&txn, book_id).await?;
        txn.commit().await?;
        Ok(dest_path)
    }

    /// Read `cover.jpg` bytes for a book if present on disk.
    pub async fn get_cover_bytes(&self, book_id: i64) -> Result<Option<Vec<u8>>> {
        let book = books::Entity::find_by_id(book_id)
            .one(&self.db)
            .await?
            .ok_or(Error::BookNotFound(book_id))?;
        let cover_path = self.root.join(&book.path).join("cover.jpg");
        if !cover_path.is_file() {
            return Ok(None);
        }
        Ok(Some(fs::read(&cover_path)?))
    }

    /// Rename a tag (case-insensitive lookup). If `new_name` already exists as another tag,
    /// merges `old_name` into it. Returns `true` if `old_name` was found and updated.
    pub async fn rename_tag(&self, old_name: &str, new_name: &str) -> Result<bool> {
        let old_trimmed = old_name.trim();
        let new_trimmed = new_name.trim();
        if old_trimmed.is_empty() || new_trimmed.is_empty() {
            return Err(Error::InvalidInput("tag names cannot be empty".into()));
        }
        let txn = self.db.begin().await?;
        let Some(old_row) = tags::Entity::find()
            .filter(
                Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(tags::Column::Name)))
                    .eq(old_trimmed.to_lowercase()),
            )
            .one(&txn)
            .await?
        else {
            return Ok(false);
        };

        let existing_target = tags::Entity::find()
            .filter(
                Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(tags::Column::Name)))
                    .eq(new_trimmed.to_lowercase()),
            )
            .one(&txn)
            .await?;

        let touched_books: Vec<i64> = books_tags_link::Entity::find()
            .filter(books_tags_link::Column::Tag.eq(old_row.id))
            .all(&txn)
            .await?
            .into_iter()
            .map(|l| l.book)
            .collect();

        match existing_target {
            Some(target_row) if target_row.id != old_row.id => {
                reassign_tag_links(&txn, old_row.id, target_row.id).await?;
                tags::Entity::delete_by_id(old_row.id).exec(&txn).await?;
            }
            _ => {
                let mut active: tags::ActiveModel = old_row.into();
                active.name = Set(new_trimmed.to_string());
                active.update(&txn).await?;
            }
        }
        for book_id in touched_books {
            mark_metadata_dirtied(&txn, book_id).await?;
        }
        txn.commit().await?;
        Ok(true)
    }

    /// Merge one or more source tags into `target` (creating `target` if needed).
    /// Returns the count of distinct books whose links were reassigned.
    pub async fn merge_tags(&self, sources: &[&str], target: &str) -> Result<usize> {
        let target_trimmed = target.trim();
        if target_trimmed.is_empty() {
            return Err(Error::InvalidInput("target tag name cannot be empty".into()));
        }
        let txn = self.db.begin().await?;
        let target_id = match tags::Entity::find()
            .filter(
                Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(tags::Column::Name)))
                    .eq(target_trimmed.to_lowercase()),
            )
            .one(&txn)
            .await?
        {
            Some(row) => row.id,
            None => tags::ActiveModel {
                name: Set(target_trimmed.to_string()),
                link: Set(String::new()),
                ..Default::default()
            }
            .insert(&txn)
            .await?
            .id,
        };

        let mut affected = std::collections::HashSet::new();
        for src in sources {
            let src_trimmed = src.trim();
            if src_trimmed.is_empty() {
                continue;
            }
            let Some(src_row) = tags::Entity::find()
                .filter(
                    Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(tags::Column::Name)))
                        .eq(src_trimmed.to_lowercase()),
                )
                .one(&txn)
                .await?
            else {
                continue;
            };
            if src_row.id == target_id {
                continue;
            }
            for book_id in reassign_tag_links(&txn, src_row.id, target_id).await? {
                affected.insert(book_id);
            }
            tags::Entity::delete_by_id(src_row.id).exec(&txn).await?;
        }
        for book_id in &affected {
            mark_metadata_dirtied(&txn, *book_id).await?;
        }
        txn.commit().await?;
        Ok(affected.len())
    }

    /// Rename an author (case-insensitive lookup), updating `authors.sort` and recomputing
    /// `books.author_sort` for affected books. Merges if `new_name` already exists.
    pub async fn rename_author(&self, old_name: &str, new_name: &str) -> Result<bool> {
        let old_trimmed = old_name.trim();
        let new_trimmed = new_name.trim();
        if old_trimmed.is_empty() || new_trimmed.is_empty() {
            return Err(Error::InvalidInput("author names cannot be empty".into()));
        }
        let txn = self.db.begin().await?;
        let Some(old_row) = authors::Entity::find()
            .filter(
                Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(
                    authors::Column::Name,
                )))
                .eq(old_trimmed.to_lowercase()),
            )
            .one(&txn)
            .await?
        else {
            return Ok(false);
        };

        let existing_target = authors::Entity::find()
            .filter(
                Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(
                    authors::Column::Name,
                )))
                .eq(new_trimmed.to_lowercase()),
            )
            .one(&txn)
            .await?;

        let touched_books: Vec<i64> = books_authors_link::Entity::find()
            .filter(books_authors_link::Column::Author.eq(old_row.id))
            .all(&txn)
            .await?
            .into_iter()
            .map(|l| l.book)
            .collect();

        match existing_target {
            Some(target_row) if target_row.id != old_row.id => {
                reassign_author_links(&txn, old_row.id, target_row.id).await?;
                authors::Entity::delete_by_id(old_row.id).exec(&txn).await?;
            }
            _ => {
                let mut active: authors::ActiveModel = old_row.into();
                active.name = Set(new_trimmed.to_string());
                active.sort = Set(Some(author_to_author_sort(new_trimmed)));
                active.update(&txn).await?;
            }
        }
        for book_id in touched_books {
            recompute_book_author_sort(&txn, book_id).await?;
            mark_metadata_dirtied(&txn, book_id).await?;
        }
        txn.commit().await?;
        Ok(true)
    }

    /// Merge one or more source authors into `target` (creating `target` if needed).
    /// Recomputes `books.author_sort` for affected books and returns the count merged.
    pub async fn merge_authors(&self, sources: &[&str], target: &str) -> Result<usize> {
        let target_trimmed = target.trim();
        if target_trimmed.is_empty() {
            return Err(Error::InvalidInput("target author name cannot be empty".into()));
        }
        let txn = self.db.begin().await?;
        let target_id = match authors::Entity::find()
            .filter(
                Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(
                    authors::Column::Name,
                )))
                .eq(target_trimmed.to_lowercase()),
            )
            .one(&txn)
            .await?
        {
            Some(row) => row.id,
            None => authors::ActiveModel {
                name: Set(target_trimmed.to_string()),
                sort: Set(Some(author_to_author_sort(target_trimmed))),
                link: Set(String::new()),
                ..Default::default()
            }
            .insert(&txn)
            .await?
            .id,
        };

        let mut affected = std::collections::HashSet::new();
        for src in sources {
            let src_trimmed = src.trim();
            if src_trimmed.is_empty() {
                continue;
            }
            let Some(src_row) = authors::Entity::find()
                .filter(
                    Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(
                        authors::Column::Name,
                    )))
                    .eq(src_trimmed.to_lowercase()),
                )
                .one(&txn)
                .await?
            else {
                continue;
            };
            if src_row.id == target_id {
                continue;
            }
            for book_id in reassign_author_links(&txn, src_row.id, target_id).await? {
                affected.insert(book_id);
            }
            authors::Entity::delete_by_id(src_row.id).exec(&txn).await?;
        }
        for book_id in &affected {
            recompute_book_author_sort(&txn, *book_id).await?;
            mark_metadata_dirtied(&txn, *book_id).await?;
        }
        txn.commit().await?;
        Ok(affected.len())
    }

    /// Return all books belonging to `series_name` ordered by `series_index ASC, id ASC`.
    pub async fn sort_by_series_index(&self, series_name: &str) -> Result<Vec<BookRecord>> {
        let needle = series_name.trim().to_lowercase();
        let Some(series_row) = series::Entity::find()
            .filter(
                Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(series::Column::Name)))
                    .eq(needle),
            )
            .one(&self.db)
            .await?
        else {
            return Ok(Vec::new());
        };
        let book_ids: Vec<i64> = books_series_link::Entity::find()
            .filter(books_series_link::Column::Series.eq(series_row.id))
            .all(&self.db)
            .await?
            .into_iter()
            .map(|l| l.book)
            .collect();
        if book_ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = books::Entity::find()
            .filter(books::Column::Id.is_in(book_ids))
            .order_by_asc(books::Column::SeriesIndex)
            .order_by_asc(books::Column::Id)
            .all(&self.db)
            .await?;
        self.hydrate_books(rows).await
    }

    async fn read_string_map_pref(&self, key: &str) -> Result<BTreeMap<String, String>> {
        match self.get_preference(key).await? {
            Some(raw) if !raw.trim().is_empty() => Ok(serde_json::from_str(&raw)?),
            _ => Ok(BTreeMap::new()),
        }
    }

    async fn write_string_map_pref(&self, key: &str, map: &BTreeMap<String, String>) -> Result<()> {
        let json = serde_json::to_string(map)?;
        self.set_preference(key, &json).await
    }

    /// Run SQLite `PRAGMA integrity_check` and verify book folders, format files, sizes,
    /// sidecar `metadata.opf` files, and link-table referential integrity.
    pub async fn check_integrity(&self) -> Result<IntegrityReport> {
        let pragma_row = IntegrityCheckRow::find_by_statement(sea_orm::Statement::from_string(
            DbBackend::Sqlite,
            "PRAGMA integrity_check",
        ))
        .one(&self.db)
        .await?;
        let pragma_integrity = pragma_row
            .map(|r| r.integrity_check)
            .unwrap_or_else(|| "unknown".to_string());

        let all_books = self.list_books().await?;
        let book_id_set: std::collections::HashSet<i64> = all_books.iter().map(|b| b.id).collect();

        let mut missing_book_dirs = Vec::new();
        let mut missing_format_files = Vec::new();
        let mut size_mismatches = Vec::new();
        let mut missing_metadata_opf = Vec::new();

        for book in &all_books {
            let book_dir = self.root.join(&book.path);
            if !book_dir.is_dir() {
                missing_book_dirs.push((book.id, book_dir));
                continue;
            }
            let opf = book_dir.join("metadata.opf");
            if !opf.is_file() {
                missing_metadata_opf.push((book.id, opf));
            }
            for fmt in &book.formats {
                if !fmt.path.is_file() {
                    missing_format_files.push((book.id, fmt.format.clone(), fmt.path.clone()));
                } else if let Ok(meta) = fs::metadata(&fmt.path)
                    && meta.len() as i64 != fmt.uncompressed_size {
                        size_mismatches.push((
                            book.id,
                            fmt.format.clone(),
                            fmt.uncompressed_size,
                            meta.len(),
                        ));
                    }
            }
        }

        let mut orphan_links = Vec::new();
        for link in books_authors_link::Entity::find().all(&self.db).await? {
            if !book_id_set.contains(&link.book) {
                orphan_links.push(format!("books_authors_link.id={} book={}", link.id, link.book));
            }
        }
        for link in books_tags_link::Entity::find().all(&self.db).await? {
            if !book_id_set.contains(&link.book) {
                orphan_links.push(format!("books_tags_link.id={} book={}", link.id, link.book));
            }
        }
        for link in books_series_link::Entity::find().all(&self.db).await? {
            if !book_id_set.contains(&link.book) {
                orphan_links.push(format!("books_series_link.id={} book={}", link.id, link.book));
            }
        }
        for link in books_publishers_link::Entity::find().all(&self.db).await? {
            if !book_id_set.contains(&link.book) {
                orphan_links.push(format!(
                    "books_publishers_link.id={} book={}",
                    link.id, link.book
                ));
            }
        }
        for link in books_ratings_link::Entity::find().all(&self.db).await? {
            if !book_id_set.contains(&link.book) {
                orphan_links.push(format!(
                    "books_ratings_link.id={} book={}",
                    link.id, link.book
                ));
            }
        }
        for link in books_languages_link::Entity::find().all(&self.db).await? {
            if !book_id_set.contains(&link.book) {
                orphan_links.push(format!(
                    "books_languages_link.id={} book={}",
                    link.id, link.book
                ));
            }
        }

        let ok = pragma_integrity.eq_ignore_ascii_case("ok")
            && missing_book_dirs.is_empty()
            && missing_format_files.is_empty()
            && size_mismatches.is_empty()
            && orphan_links.is_empty();

        Ok(IntegrityReport {
            ok,
            pragma_integrity,
            missing_book_dirs,
            missing_format_files,
            size_mismatches,
            missing_metadata_opf,
            orphan_links,
        })
    }

    async fn has_sqlite_table(&self, name: &str) -> Result<bool> {
        Ok(sqlite_master::Entity::find()
            .filter(sqlite_master::Column::Name.eq(name))
            .one(&self.db)
            .await?
            .is_some())
    }

    async fn hydrate_books(&self, book_rows: Vec<books::Model>) -> Result<Vec<BookRecord>> {
        self.hydrate_books_inner(book_rows, false).await
    }

    async fn hydrate_books_inner(
        &self,
        book_rows: Vec<books::Model>,
        load_all: bool,
    ) -> Result<Vec<BookRecord>> {
        if book_rows.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<i64> = if load_all {
            Vec::new()
        } else {
            book_rows.iter().map(|b| b.id).collect()
        };
        let ids_slice = ids.as_slice();
        let db = &self.db;

        let authors_fut = async {
            let mut stmt = Query::select();
            stmt.column((books_authors_link::Entity, books_authors_link::Column::Book))
                .expr_as(
                    Expr::col((authors::Entity, authors::Column::Name)),
                    Alias::new("value"),
                )
                .from(books_authors_link::Entity)
                .inner_join(
                    authors::Entity,
                    Expr::col((books_authors_link::Entity, books_authors_link::Column::Author))
                        .equals((authors::Entity, authors::Column::Id)),
                )
                .order_by(
                    (books_authors_link::Entity, books_authors_link::Column::Id),
                    Order::Asc,
                );
            if !load_all {
                stmt.and_where(
                    Expr::col((books_authors_link::Entity, books_authors_link::Column::Book))
                        .is_in(ids_slice.iter().copied()),
                );
            }
            let rows = BookTextRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                .all(db)
                .await?;
            let mut book_authors: HashMap<i64, Vec<String>> = HashMap::new();
            for row in rows {
                book_authors.entry(row.book).or_default().push(row.value);
            }
            Ok::<_, Error>(book_authors)
        };

        let tags_fut = async {
            let mut stmt = Query::select();
            stmt.column((books_tags_link::Entity, books_tags_link::Column::Book))
                .expr_as(
                    Expr::col((tags::Entity, tags::Column::Name)),
                    Alias::new("value"),
                )
                .from(books_tags_link::Entity)
                .inner_join(
                    tags::Entity,
                    Expr::col((books_tags_link::Entity, books_tags_link::Column::Tag))
                        .equals((tags::Entity, tags::Column::Id)),
                )
                .order_by(
                    (books_tags_link::Entity, books_tags_link::Column::Id),
                    Order::Asc,
                );
            if !load_all {
                stmt.and_where(
                    Expr::col((books_tags_link::Entity, books_tags_link::Column::Book))
                        .is_in(ids_slice.iter().copied()),
                );
            }
            let rows = BookTextRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                .all(db)
                .await?;
            let mut book_tags: HashMap<i64, Vec<String>> = HashMap::new();
            for row in rows {
                book_tags.entry(row.book).or_default().push(row.value);
            }
            Ok::<_, Error>(book_tags)
        };

        let series_fut = async {
            let mut stmt = Query::select();
            stmt.column((books_series_link::Entity, books_series_link::Column::Book))
                .expr_as(
                    Expr::col((series::Entity, series::Column::Name)),
                    Alias::new("value"),
                )
                .from(books_series_link::Entity)
                .inner_join(
                    series::Entity,
                    Expr::col((books_series_link::Entity, books_series_link::Column::Series))
                        .equals((series::Entity, series::Column::Id)),
                );
            if !load_all {
                stmt.and_where(
                    Expr::col((books_series_link::Entity, books_series_link::Column::Book))
                        .is_in(ids_slice.iter().copied()),
                );
            }
            let rows = BookTextRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                .all(db)
                .await?;
            let mut book_series: HashMap<i64, String> = HashMap::with_capacity(rows.len());
            for row in rows {
                book_series.insert(row.book, row.value);
            }
            Ok::<_, Error>(book_series)
        };

        let publishers_fut = async {
            let mut stmt = Query::select();
            stmt.column((
                books_publishers_link::Entity,
                books_publishers_link::Column::Book,
            ))
            .expr_as(
                Expr::col((publishers::Entity, publishers::Column::Name)),
                Alias::new("value"),
            )
            .from(books_publishers_link::Entity)
            .inner_join(
                publishers::Entity,
                Expr::col((
                    books_publishers_link::Entity,
                    books_publishers_link::Column::Publisher,
                ))
                .equals((publishers::Entity, publishers::Column::Id)),
            );
            if !load_all {
                stmt.and_where(
                    Expr::col((
                        books_publishers_link::Entity,
                        books_publishers_link::Column::Book,
                    ))
                    .is_in(ids_slice.iter().copied()),
                );
            }
            let rows = BookTextRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                .all(db)
                .await?;
            let mut book_publishers: HashMap<i64, String> = HashMap::with_capacity(rows.len());
            for row in rows {
                book_publishers.insert(row.book, row.value);
            }
            Ok::<_, Error>(book_publishers)
        };

        let comments_fut = async {
            let mut select = comments::Entity::find();
            if !load_all {
                select = select.filter(comments::Column::Book.is_in(ids_slice.iter().copied()));
            }
            let comment_rows = select.all(db).await?;
            let mut comment_map: HashMap<i64, String> = HashMap::with_capacity(comment_rows.len());
            for c in comment_rows {
                comment_map.insert(c.book, c.text);
            }
            Ok::<_, Error>(comment_map)
        };

        let ratings_fut = async {
            let mut stmt = Query::select();
            stmt.column((books_ratings_link::Entity, books_ratings_link::Column::Book))
                .expr_as(
                    Expr::col((ratings::Entity, ratings::Column::Rating)),
                    Alias::new("rating"),
                )
                .from(books_ratings_link::Entity)
                .inner_join(
                    ratings::Entity,
                    Expr::col((books_ratings_link::Entity, books_ratings_link::Column::Rating))
                        .equals((ratings::Entity, ratings::Column::Id)),
                );
            if !load_all {
                stmt.and_where(
                    Expr::col((books_ratings_link::Entity, books_ratings_link::Column::Book))
                        .is_in(ids_slice.iter().copied()),
                );
            }
            let rows = BookRatingRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                .all(db)
                .await?;
            let mut book_ratings: HashMap<i64, i64> = HashMap::with_capacity(rows.len());
            for row in rows {
                if let Some(val) = row.rating {
                    book_ratings.insert(row.book, val);
                }
            }
            Ok::<_, Error>(book_ratings)
        };

        let languages_fut = async {
            let mut stmt = Query::select();
            stmt.column((
                books_languages_link::Entity,
                books_languages_link::Column::Book,
            ))
            .expr_as(
                Expr::col((languages::Entity, languages::Column::LangCode)),
                Alias::new("value"),
            )
            .from(books_languages_link::Entity)
            .inner_join(
                languages::Entity,
                Expr::col((
                    books_languages_link::Entity,
                    books_languages_link::Column::LangCode,
                ))
                .equals((languages::Entity, languages::Column::Id)),
            )
            .order_by(
                (
                    books_languages_link::Entity,
                    books_languages_link::Column::ItemOrder,
                ),
                Order::Asc,
            )
            .order_by(
                (
                    books_languages_link::Entity,
                    books_languages_link::Column::Id,
                ),
                Order::Asc,
            );
            if !load_all {
                stmt.and_where(
                    Expr::col((
                        books_languages_link::Entity,
                        books_languages_link::Column::Book,
                    ))
                    .is_in(ids_slice.iter().copied()),
                );
            }
            let rows = BookTextRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                .all(db)
                .await?;
            let mut book_languages: HashMap<i64, Vec<String>> = HashMap::new();
            for row in rows {
                book_languages.entry(row.book).or_default().push(row.value);
            }
            Ok::<_, Error>(book_languages)
        };

        let identifiers_fut = async {
            let mut select = identifiers::Entity::find();
            if !load_all {
                select = select.filter(identifiers::Column::Book.is_in(ids_slice.iter().copied()));
            }
            let id_rows = select.all(db).await?;
            let mut book_ids: HashMap<i64, BTreeMap<String, String>> = HashMap::new();
            for row in id_rows {
                book_ids
                    .entry(row.book)
                    .or_default()
                    .insert(row.id_type, row.val);
            }
            Ok::<_, Error>(book_ids)
        };

        let formats_fut = async {
            let mut select = data::Entity::find();
            if !load_all {
                select = select.filter(data::Column::Book.is_in(ids_slice.iter().copied()));
            }
            let data_rows = select.order_by(data::Column::Format, Order::Asc).all(db).await?;
            let mut book_formats: HashMap<i64, Vec<data::Model>> = HashMap::new();
            for row in data_rows {
                book_formats.entry(row.book).or_default().push(row);
            }
            Ok::<_, Error>(book_formats)
        };

        let (
            mut book_authors,
            mut book_tags,
            mut book_series,
            mut book_publishers,
            mut comment_map,
            mut book_ratings,
            mut book_languages,
            mut book_ids,
            mut book_formats,
        ) = tokio::try_join!(
            Box::pin(authors_fut),
            Box::pin(tags_fut),
            Box::pin(series_fut),
            Box::pin(publishers_fut),
            Box::pin(comments_fut),
            Box::pin(ratings_fut),
            Box::pin(languages_fut),
            Box::pin(identifiers_fut),
            Box::pin(formats_fut),
        )?;

        let mut records = Vec::with_capacity(book_rows.len());
        for b in book_rows {
            let book_dir = self.root.join(&b.path);
            let formats = book_formats
                .remove(&b.id)
                .unwrap_or_default()
                .into_iter()
                .map(|d| {
                    let ext = d.format.to_ascii_lowercase();
                    let path = book_dir.join(format!("{}.{}", d.name, ext));
                    FormatInfo {
                        format: d.format.to_ascii_uppercase(),
                        name: d.name,
                        uncompressed_size: d.uncompressed_size,
                        path,
                    }
                })
                .collect();

            records.push(BookRecord {
                id: b.id,
                title: b.title,
                sort: b.sort,
                authors: book_authors.remove(&b.id).unwrap_or_default(),
                author_sort: b.author_sort,
                tags: book_tags.remove(&b.id).unwrap_or_default(),
                series: book_series.remove(&b.id),
                series_index: b.series_index,
                publisher: book_publishers.remove(&b.id),
                comments: comment_map.remove(&b.id),
                rating: book_ratings.remove(&b.id),
                languages: book_languages.remove(&b.id).unwrap_or_default(),
                identifiers: book_ids.remove(&b.id).unwrap_or_default(),
                formats,
                path: b.path,
                uuid: b.uuid,
                timestamp: b.timestamp,
                pubdate: b.pubdate,
                last_modified: b.last_modified,
                has_cover: b.has_cover.unwrap_or(false),
            });
        }
        Ok(records)
    }
}

fn normalize_format(format: &str) -> Result<String> {
    let trimmed = format.trim().trim_start_matches('.').to_ascii_uppercase();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(Error::InvalidInput(format!("invalid format '{format}'")));
    }
    Ok(trimmed)
}

pub(crate) async fn mark_metadata_dirtied<C: ConnectionTrait>(
    conn: &C,
    book_id: i64,
) -> Result<()> {
    let existing = metadata_dirtied::Entity::find()
        .filter(metadata_dirtied::Column::Book.eq(book_id))
        .one(conn)
        .await?;
    if existing.is_none() {
        metadata_dirtied::ActiveModel {
            book: Set(book_id),
            ..Default::default()
        }
        .insert(conn)
        .await?;
    }
    Ok(())
}

async fn sync_authors<C: ConnectionTrait>(
    conn: &C,
    book_id: i64,
    author_names: &[String],
) -> Result<()> {
    books_authors_link::Entity::delete_many()
        .filter(books_authors_link::Column::Book.eq(book_id))
        .exec(conn)
        .await?;
    let mut seen = std::collections::HashSet::new();
    for name in author_names {
        let trimmed = name.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_lowercase()) {
            continue;
        }
        let author_id = match authors::Entity::find()
            .filter(
                Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(
                    authors::Column::Name,
                )))
                .eq(trimmed.to_lowercase()),
            )
            .one(conn)
            .await?
        {
            Some(row) => row.id,
            None => authors::ActiveModel {
                name: Set(trimmed.to_string()),
                sort: Set(Some(author_to_author_sort(trimmed))),
                link: Set(String::new()),
                ..Default::default()
            }
            .insert(conn)
            .await?
            .id,
        };
        books_authors_link::ActiveModel {
            book: Set(book_id),
            author: Set(author_id),
            ..Default::default()
        }
        .insert(conn)
        .await?;
    }
    Ok(())
}

async fn sync_tags<C: ConnectionTrait>(conn: &C, book_id: i64, tag_names: &[String]) -> Result<()> {
    books_tags_link::Entity::delete_many()
        .filter(books_tags_link::Column::Book.eq(book_id))
        .exec(conn)
        .await?;
    let mut seen = std::collections::HashSet::new();
    for name in tag_names {
        let trimmed = name.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_lowercase()) {
            continue;
        }
        let tag_id = match tags::Entity::find()
            .filter(
                Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(
                    tags::Column::Name,
                )))
                .eq(trimmed.to_lowercase()),
            )
            .one(conn)
            .await?
        {
            Some(row) => row.id,
            None => tags::ActiveModel {
                name: Set(trimmed.to_string()),
                link: Set(String::new()),
                ..Default::default()
            }
            .insert(conn)
            .await?
            .id,
        };
        books_tags_link::ActiveModel {
            book: Set(book_id),
            tag: Set(tag_id),
            ..Default::default()
        }
        .insert(conn)
        .await?;
    }
    Ok(())
}

async fn sync_series<C: ConnectionTrait>(
    conn: &C,
    book_id: i64,
    series_name: Option<&str>,
) -> Result<()> {
    books_series_link::Entity::delete_many()
        .filter(books_series_link::Column::Book.eq(book_id))
        .exec(conn)
        .await?;
    let Some(name) = series_name.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let series_id = match series::Entity::find()
        .filter(
            Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(
                series::Column::Name,
            )))
            .eq(name.to_lowercase()),
        )
        .one(conn)
        .await?
    {
        Some(row) => row.id,
        None => series::ActiveModel {
            name: Set(name.to_string()),
            sort: Set(Some(title_sort(name))),
            link: Set(String::new()),
            ..Default::default()
        }
        .insert(conn)
        .await?
        .id,
    };
    books_series_link::ActiveModel {
        book: Set(book_id),
        series: Set(series_id),
        ..Default::default()
    }
    .insert(conn)
    .await?;
    Ok(())
}

async fn sync_publisher<C: ConnectionTrait>(
    conn: &C,
    book_id: i64,
    pub_name: Option<&str>,
) -> Result<()> {
    books_publishers_link::Entity::delete_many()
        .filter(books_publishers_link::Column::Book.eq(book_id))
        .exec(conn)
        .await?;
    let Some(name) = pub_name.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let pub_id = match publishers::Entity::find()
        .filter(
            Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(
                publishers::Column::Name,
            )))
            .eq(name.to_lowercase()),
        )
        .one(conn)
        .await?
    {
        Some(row) => row.id,
        None => publishers::ActiveModel {
            name: Set(name.to_string()),
            sort: Set(Some(name.to_string())),
            link: Set(String::new()),
            ..Default::default()
        }
        .insert(conn)
        .await?
        .id,
    };
    books_publishers_link::ActiveModel {
        book: Set(book_id),
        publisher: Set(pub_id),
        ..Default::default()
    }
    .insert(conn)
    .await?;
    Ok(())
}

async fn sync_comments<C: ConnectionTrait>(
    conn: &C,
    book_id: i64,
    comment_text: Option<&str>,
) -> Result<()> {
    let existing = comments::Entity::find()
        .filter(comments::Column::Book.eq(book_id))
        .one(conn)
        .await?;
    match comment_text.map(str::trim).filter(|s| !s.is_empty()) {
        None => {
            if let Some(row) = existing {
                comments::Entity::delete_by_id(row.id).exec(conn).await?;
            }
        }
        Some(text) => match existing {
            Some(row) => {
                let mut active: comments::ActiveModel = row.into();
                active.text = Set(text.to_string());
                active.update(conn).await?;
            }
            None => {
                comments::ActiveModel {
                    book: Set(book_id),
                    text: Set(text.to_string()),
                    ..Default::default()
                }
                .insert(conn)
                .await?;
            }
        },
    }
    Ok(())
}

async fn sync_identifiers<C: ConnectionTrait>(
    conn: &C,
    book_id: i64,
    ids: &BTreeMap<String, String>,
) -> Result<()> {
    identifiers::Entity::delete_many()
        .filter(identifiers::Column::Book.eq(book_id))
        .exec(conn)
        .await?;
    for (id_type, val) in ids {
        let t = id_type.trim().to_ascii_lowercase();
        let v = val.trim();
        if t.is_empty() || v.is_empty() {
            continue;
        }
        identifiers::ActiveModel {
            book: Set(book_id),
            id_type: Set(t),
            val: Set(v.to_string()),
            ..Default::default()
        }
        .insert(conn)
        .await?;
    }
    Ok(())
}

async fn sync_rating<C: ConnectionTrait>(
    conn: &C,
    book_id: i64,
    rating: Option<i64>,
) -> Result<()> {
    books_ratings_link::Entity::delete_many()
        .filter(books_ratings_link::Column::Book.eq(book_id))
        .exec(conn)
        .await?;
    let Some(val) = rating else {
        return Ok(());
    };
    if !(0..=10).contains(&val) {
        return Err(Error::InvalidInput(format!(
            "rating must be between 0 and 10, got {val}"
        )));
    }
    let rating_id = match ratings::Entity::find()
        .filter(ratings::Column::Rating.eq(val))
        .one(conn)
        .await?
    {
        Some(row) => row.id,
        None => ratings::ActiveModel {
            rating: Set(Some(val)),
            link: Set(String::new()),
            ..Default::default()
        }
        .insert(conn)
        .await?
        .id,
    };
    books_ratings_link::ActiveModel {
        book: Set(book_id),
        rating: Set(rating_id),
        ..Default::default()
    }
    .insert(conn)
    .await?;
    Ok(())
}

async fn sync_languages<C: ConnectionTrait>(
    conn: &C,
    book_id: i64,
    lang_codes: &[String],
) -> Result<()> {
    books_languages_link::Entity::delete_many()
        .filter(books_languages_link::Column::Book.eq(book_id))
        .exec(conn)
        .await?;
    let mut seen = std::collections::HashSet::new();
    let mut order = 0i64;
    for code in lang_codes {
        let norm = code.trim().to_ascii_lowercase();
        if norm.is_empty() || !seen.insert(norm.clone()) {
            continue;
        }
        let lang_id = match languages::Entity::find()
            .filter(
                Expr::expr(sea_orm::sea_query::Func::lower(Expr::col(
                    languages::Column::LangCode,
                )))
                .eq(norm.clone()),
            )
            .one(conn)
            .await?
        {
            Some(row) => row.id,
            None => languages::ActiveModel {
                lang_code: Set(norm),
                link: Set(String::new()),
                ..Default::default()
            }
            .insert(conn)
            .await?
            .id,
        };
        books_languages_link::ActiveModel {
            book: Set(book_id),
            lang_code: Set(lang_id),
            item_order: Set(order),
            ..Default::default()
        }
        .insert(conn)
        .await?;
        order += 1;
    }
    Ok(())
}

async fn reassign_tag_links<C: ConnectionTrait>(
    conn: &C,
    from_tag_id: i64,
    to_tag_id: i64,
) -> Result<Vec<i64>> {
    let links = books_tags_link::Entity::find()
        .filter(books_tags_link::Column::Tag.eq(from_tag_id))
        .all(conn)
        .await?;
    let mut books = Vec::with_capacity(links.len());
    for link in links {
        books.push(link.book);
        let already = books_tags_link::Entity::find()
            .filter(books_tags_link::Column::Book.eq(link.book))
            .filter(books_tags_link::Column::Tag.eq(to_tag_id))
            .one(conn)
            .await?
            .is_some();
        if already {
            books_tags_link::Entity::delete_by_id(link.id)
                .exec(conn)
                .await?;
        } else {
            let mut active: books_tags_link::ActiveModel = link.into();
            active.tag = Set(to_tag_id);
            active.update(conn).await?;
        }
    }
    Ok(books)
}

async fn reassign_author_links<C: ConnectionTrait>(
    conn: &C,
    from_author_id: i64,
    to_author_id: i64,
) -> Result<Vec<i64>> {
    let links = books_authors_link::Entity::find()
        .filter(books_authors_link::Column::Author.eq(from_author_id))
        .all(conn)
        .await?;
    let mut books = Vec::with_capacity(links.len());
    for link in links {
        books.push(link.book);
        let already = books_authors_link::Entity::find()
            .filter(books_authors_link::Column::Book.eq(link.book))
            .filter(books_authors_link::Column::Author.eq(to_author_id))
            .one(conn)
            .await?
            .is_some();
        if already {
            books_authors_link::Entity::delete_by_id(link.id)
                .exec(conn)
                .await?;
        } else {
            let mut active: books_authors_link::ActiveModel = link.into();
            active.author = Set(to_author_id);
            active.update(conn).await?;
        }
    }
    Ok(books)
}

async fn recompute_book_author_sort<C: ConnectionTrait>(conn: &C, book_id: i64) -> Result<()> {
    let links = books_authors_link::Entity::find()
        .filter(books_authors_link::Column::Book.eq(book_id))
        .order_by_asc(books_authors_link::Column::Id)
        .all(conn)
        .await?;
    let mut names = Vec::with_capacity(links.len());
    for link in links {
        if let Some(a) = authors::Entity::find_by_id(link.author).one(conn).await? {
            names.push(a.name);
        }
    }
    if let Some(book) = books::Entity::find_by_id(book_id).one(conn).await? {
        let mut active: books::ActiveModel = book.into();
        active.author_sort = Set(Some(authors_to_sort(&names)));
        active.last_modified = Set(now_timestamp());
        active.update(conn).await?;
    }
    Ok(())
}

// Re-export QueryTrait helper usage assertion to keep imports clean in case of future tweaks.
#[allow(dead_code)]
fn _assert_query_trait<T: QueryTrait>() {}
