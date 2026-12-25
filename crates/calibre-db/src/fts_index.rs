//! Builder helper for Calibre's `full-text-search.db` (`books_text` + `books_fts` FTS5).
//!
//! Uses pure SeaORM 2.0 (`connect_sqlite` + `Statement::from_sql_and_values`); zero `rusqlite`.

use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, Value};
use serde::{Deserialize, Serialize};

use crate::connect::connect_sqlite;
use crate::error::Result;
use crate::library::Library;

/// Summary statistics returned by [`index_book_fts_text`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FtsIndexEntry {
    pub book_id: i64,
    pub format: String,
    pub chars_indexed: usize,
}

/// Ensure `full-text-search.db` exists inside `lib.root()` with Calibre-compatible
/// `books_text`, `books_fts`, and `books_fts_stemmed` tables plus sync triggers.
pub async fn ensure_fts_database(lib: &Library) -> Result<DatabaseConnection> {
    let fts_path = lib.root().join("full-text-search.db");
    let create = !fts_path.is_file();
    let db = connect_sqlite(&fts_path, create).await?;
    ensure_fts_schema(&db).await?;
    Ok(db)
}

/// Initialize the FTS5 tables and triggers on `db` if they do not already exist.
pub async fn ensure_fts_schema(db: &DatabaseConnection) -> Result<()> {
    let ddl = r#"
CREATE TABLE IF NOT EXISTS books_text (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    book INTEGER NOT NULL,
    format TEXT NOT NULL,
    searchable_text TEXT NOT NULL,
    UNIQUE(book, format)
);
CREATE VIRTUAL TABLE IF NOT EXISTS books_fts USING fts5(
    searchable_text,
    content = 'books_text',
    content_rowid = 'id',
    tokenize = 'unicode61 remove_diacritics 2'
);
CREATE VIRTUAL TABLE IF NOT EXISTS books_fts_stemmed USING fts5(
    searchable_text,
    content = 'books_text',
    content_rowid = 'id',
    tokenize = 'porter unicode61 remove_diacritics 2'
);
CREATE TRIGGER IF NOT EXISTS books_fts_insert_trg AFTER INSERT ON books_text
BEGIN
    INSERT INTO books_fts(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
    INSERT INTO books_fts_stemmed(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
END;
CREATE TRIGGER IF NOT EXISTS books_fts_delete_trg AFTER DELETE ON books_text
BEGIN
    INSERT INTO books_fts(books_fts, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
    INSERT INTO books_fts_stemmed(books_fts_stemmed, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
END;
CREATE TRIGGER IF NOT EXISTS books_fts_update_trg AFTER UPDATE ON books_text
BEGIN
    INSERT INTO books_fts(books_fts, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
    INSERT INTO books_fts(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
    INSERT INTO books_fts_stemmed(books_fts_stemmed, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
    INSERT INTO books_fts_stemmed(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
END;
"#;
    db.execute_raw(Statement::from_string(DbBackend::Sqlite, ddl.to_string()))
        .await?;
    Ok(())
}

/// Insert or replace searchable text for `(book_id, format)` in `full-text-search.db`.
pub async fn index_book_fts_text(
    lib: &Library,
    book_id: i64,
    format: &str,
    searchable_text: &str,
) -> Result<FtsIndexEntry> {
    let fmt = format.trim().to_ascii_uppercase();
    let db = ensure_fts_database(lib).await?;
    let stmt = Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "INSERT INTO books_text (book, format, searchable_text) VALUES (?1, ?2, ?3) \
         ON CONFLICT(book, format) DO UPDATE SET searchable_text = excluded.searchable_text",
        [
            Value::from(book_id),
            Value::from(fmt.clone()),
            Value::from(searchable_text.to_string()),
        ],
    );
    db.execute_raw(stmt).await?;
    Ok(FtsIndexEntry {
        book_id,
        format: fmt,
        chars_indexed: searchable_text.chars().count(),
    })
}
