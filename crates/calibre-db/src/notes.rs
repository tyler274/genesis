//! Category-item notes database backed by pure SeaORM 2.0 (`.calnotes/notes.db`).
//!
//! Stores rich notes (HTML/Markdown/plain text) attached to Calibre category items
//! such as `authors`, `tags`, `series`, `publisher`, or custom columns (`#col`).
//! Uses FTS5 (`notes_fts`) for fast full-text search with zero `rusqlite`.

use std::time::{SystemTime, UNIX_EPOCH};

use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait,
    QueryFilter, QueryOrder, Set, Statement, Value,
};
use serde::{Deserialize, Serialize};

use crate::connect::connect_sqlite;
use crate::error::{Error, Result};
use crate::library::Library;

mod entity {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "notes")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub colname: String,
        pub item: String,
        pub doc: String,
        pub searchable_text: String,
        pub mtime: f64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// A note attached to a single `(category, item)` pair inside `.calnotes/notes.db`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CategoryNote {
    pub id: i64,
    pub category: String,
    pub item: String,
    pub doc: String,
    pub searchable_text: String,
    pub mtime: f64,
}

impl From<entity::Model> for CategoryNote {
    fn from(m: entity::Model) -> Self {
        Self {
            id: m.id,
            category: m.colname,
            item: m.item,
            doc: m.doc,
            searchable_text: m.searchable_text,
            mtime: m.mtime,
        }
    }
}

/// Normalize and validate a category name (e.g. `authors`, `tags`, `series`, `publisher`, `#shelf`).
pub fn normalize_note_category(category: &str) -> Result<String> {
    let trimmed = category.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput("note category cannot be empty".into()));
    }
    if trimmed.len() > 128
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '#'))
    {
        return Err(Error::InvalidInput(format!(
            "invalid note category '{category}'"
        )));
    }
    Ok(trimmed)
}

/// Normalize and validate a category item name.
pub fn normalize_note_item(item: &str) -> Result<String> {
    let trimmed = item.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput("note item cannot be empty".into()));
    }
    if trimmed.chars().any(|c| c == '\0') {
        return Err(Error::InvalidInput(
            "note item cannot contain null bytes".into(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Strip simple HTML tags and collapse whitespace to produce FTS-friendly plain text.
pub fn strip_note_markup(doc: &str) -> String {
    let mut out = String::with_capacity(doc.len());
    let mut in_tag = false;
    for ch in doc.chars() {
        match ch {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn notes_db_path(lib: &Library) -> std::path::PathBuf {
    lib.root().join(".calnotes").join("notes.db")
}

/// Open (and create if needed) `.calnotes/notes.db` inside `lib.root()` and ensure schema exists.
pub async fn ensure_notes_database(lib: &Library) -> Result<DatabaseConnection> {
    let db_path = notes_db_path(lib);
    let create = !db_path.is_file();
    if create && let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let db = connect_sqlite(&db_path, create).await?;
    ensure_notes_schema(&db).await?;
    Ok(db)
}

/// Initialize the `notes` table, `notes_fts` FTS5 virtual table, and sync triggers.
pub async fn ensure_notes_schema(db: &DatabaseConnection) -> Result<()> {
    let ddl = r#"
CREATE TABLE IF NOT EXISTS notes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    colname TEXT NOT NULL COLLATE PYNOCASE,
    item TEXT NOT NULL COLLATE PYNOCASE,
    doc TEXT NOT NULL DEFAULT '',
    searchable_text TEXT NOT NULL DEFAULT '',
    mtime REAL NOT NULL,
    UNIQUE(colname, item)
);
CREATE VIRTUAL TABLE IF NOT EXISTS notes_fts USING fts5(
    searchable_text,
    content = 'notes',
    content_rowid = 'id',
    tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER IF NOT EXISTS notes_fts_insert_trg AFTER INSERT ON notes
BEGIN
    INSERT INTO notes_fts(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
END;
CREATE TRIGGER IF NOT EXISTS notes_fts_delete_trg AFTER DELETE ON notes
BEGIN
    INSERT INTO notes_fts(notes_fts, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
END;
CREATE TRIGGER IF NOT EXISTS notes_fts_update_trg AFTER UPDATE ON notes
BEGIN
    INSERT INTO notes_fts(notes_fts, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
    INSERT INTO notes_fts(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
END;
"#;
    db.execute_raw(Statement::from_string(DbBackend::Sqlite, ddl.to_string()))
        .await?;
    Ok(())
}

async fn open_existing_notes_db(lib: &Library) -> Result<Option<DatabaseConnection>> {
    let db_path = notes_db_path(lib);
    if !db_path.is_file() {
        return Ok(None);
    }
    let db = connect_sqlite(&db_path, false).await?;
    ensure_notes_schema(&db).await?;
    Ok(Some(db))
}

fn unix_now_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn build_fts_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("\"{}\"*", s.replace('"', "\"\"")))
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" AND "))
    }
}

/// Create or update the note for `(category, item)` in `.calnotes/notes.db`.
pub async fn set_note(
    lib: &Library,
    category: &str,
    item: &str,
    doc: &str,
) -> Result<CategoryNote> {
    let colname = normalize_note_category(category)?;
    let item_norm = normalize_note_item(item)?;
    let searchable = strip_note_markup(doc);
    let mtime = unix_now_f64();
    let db = ensure_notes_database(lib).await?;

    let existing = entity::Entity::find()
        .filter(entity::Column::Colname.eq(&colname))
        .filter(entity::Column::Item.eq(&item_norm))
        .one(&db)
        .await?;

    let saved = match existing {
        Some(row) => {
            let mut active: entity::ActiveModel = row.into();
            active.doc = Set(doc.to_string());
            active.searchable_text = Set(searchable);
            active.mtime = Set(mtime);
            active.update(&db).await?
        }
        None => {
            entity::ActiveModel {
                colname: Set(colname),
                item: Set(item_norm),
                doc: Set(doc.to_string()),
                searchable_text: Set(searchable),
                mtime: Set(mtime),
                ..Default::default()
            }
            .insert(&db)
            .await?
        }
    };

    Ok(saved.into())
}

/// Retrieve the note for `(category, item)`, returning `Ok(None)` if absent.
pub async fn get_note(
    lib: &Library,
    category: &str,
    item: &str,
) -> Result<Option<CategoryNote>> {
    let colname = normalize_note_category(category)?;
    let item_norm = normalize_note_item(item)?;
    let Some(db) = open_existing_notes_db(lib).await? else {
        return Ok(None);
    };
    let found = entity::Entity::find()
        .filter(entity::Column::Colname.eq(&colname))
        .filter(entity::Column::Item.eq(&item_norm))
        .one(&db)
        .await?;
    Ok(found.map(CategoryNote::from))
}

/// Delete the note for `(category, item)`, returning `true` if a row was removed.
pub async fn delete_note(lib: &Library, category: &str, item: &str) -> Result<bool> {
    let colname = normalize_note_category(category)?;
    let item_norm = normalize_note_item(item)?;
    let Some(db) = open_existing_notes_db(lib).await? else {
        return Ok(false);
    };
    let res = entity::Entity::delete_many()
        .filter(entity::Column::Colname.eq(&colname))
        .filter(entity::Column::Item.eq(&item_norm))
        .exec(&db)
        .await?;
    Ok(res.rows_affected > 0)
}

/// List notes stored in `.calnotes/notes.db`, optionally filtered to a single category.
pub async fn list_notes(lib: &Library, category: Option<&str>) -> Result<Vec<CategoryNote>> {
    let cat_filter = match category.map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => Some(normalize_note_category(c)?),
        None => None,
    };
    let Some(db) = open_existing_notes_db(lib).await? else {
        return Ok(Vec::new());
    };
    let mut query = entity::Entity::find();
    if let Some(cat) = cat_filter {
        query = query.filter(entity::Column::Colname.eq(cat));
    }
    let rows = query
        .order_by_asc(entity::Column::Colname)
        .order_by_asc(entity::Column::Item)
        .all(&db)
        .await?;
    Ok(rows.into_iter().map(CategoryNote::from).collect())
}

/// Full-text search notes across `notes_fts`, optionally scoped to a single category.
///
/// Matches against `doc` / `searchable_text` via FTS5 prefix tokens and also matches
/// item names case-insensitively so searching by author/tag name returns its note.
pub async fn search_notes(
    lib: &Library,
    query: &str,
    category: Option<&str>,
) -> Result<Vec<CategoryNote>> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return list_notes(lib, category).await;
    }
    let cat_filter = match category.map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => Some(normalize_note_category(c)?),
        None => None,
    };
    let Some(db) = open_existing_notes_db(lib).await? else {
        return Ok(Vec::new());
    };

    let mut matched_ids = Vec::new();
    if let Some(fts_query) = build_fts_query(trimmed) {
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT rowid AS id FROM notes_fts WHERE notes_fts MATCH ?1 ORDER BY bm25(notes_fts)",
                [Value::from(fts_query)],
            ))
            .await?;
        for row in rows {
            if let Ok(id) = row.try_get::<i64>("", "id") {
                matched_ids.push(id);
            }
        }
    }

    // Also include direct item-name matches so searching for an author/tag name finds its note.
    let needle = trimmed.to_ascii_lowercase();
    let mut all_q = entity::Entity::find();
    if let Some(ref cat) = cat_filter {
        all_q = all_q.filter(entity::Column::Colname.eq(cat));
    }
    let all_rows = all_q
        .order_by_asc(entity::Column::Colname)
        .order_by_asc(entity::Column::Item)
        .all(&db)
        .await?;

    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();

    // Preserve FTS relevance ordering first.
    for id in matched_ids {
        if let Some(row) = all_rows.iter().find(|r| r.id == id)
            && seen.insert(row.id)
        {
            out.push(CategoryNote::from(row.clone()));
        }
    }
    // Append case-insensitive item or substring matches not already returned by FTS.
    for row in all_rows {
        if seen.contains(&row.id) {
            continue;
        }
        if row.item.to_ascii_lowercase().contains(&needle)
            || row.searchable_text.to_ascii_lowercase().contains(&needle)
        {
            seen.insert(row.id);
            out.push(CategoryNote::from(row));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn validates_and_strips_markup() {
        assert_eq!(normalize_note_category("  Authors ").unwrap(), "authors");
        assert_eq!(normalize_note_category("#Shelf-1").unwrap(), "#shelf-1");
        assert!(normalize_note_category("").is_err());
        assert!(normalize_note_category("bad/cat").is_err());
        assert_eq!(
            strip_note_markup("<p>Hello <b>Dune</b>\n  World!</p>"),
            "Hello Dune World!"
        );
    }

    #[tokio::test]
    async fn notes_crud_and_fts_search_roundtrip() {
        let tmp = TempDir::new().unwrap();
        let lib = Library::create(tmp.path().join("lib")).await.unwrap();

        // Empty library returns empty list & None without error.
        assert!(list_notes(&lib, None).await.unwrap().is_empty());
        assert!(get_note(&lib, "authors", "Frank Herbert").await.unwrap().is_none());
        assert!(!delete_note(&lib, "authors", "Frank Herbert").await.unwrap());

        let created = set_note(
            &lib,
            "Authors",
            "Frank Herbert",
            "<p>Born in Tacoma. Wrote <em>Dune</em> and the Arrakis chronicles.</p>",
        )
        .await
        .unwrap();
        assert_eq!(created.category, "authors");
        assert_eq!(created.item, "Frank Herbert");
        assert_eq!(
            created.searchable_text,
            "Born in Tacoma. Wrote Dune and the Arrakis chronicles."
        );
        assert!(lib.root().join(".calnotes").join("notes.db").is_file());

        set_note(&lib, "tags", "Sci-Fi", "Speculative fiction classics.")
            .await
            .unwrap();
        set_note(&lib, "series", "Dune Chronicles", "Six core novels.")
            .await
            .unwrap();

        // Case-insensitive lookup (PYNOCASE).
        let fetched = get_note(&lib, "authors", "frank herbert")
            .await
            .unwrap()
            .expect("note should exist");
        assert_eq!(fetched.id, created.id);

        // Update replaces doc & FTS index cleanly.
        let updated = set_note(
            &lib,
            "authors",
            "Frank Herbert",
            "Updated note mentioning Bene Gesserit.",
        )
        .await
        .unwrap();
        assert_eq!(updated.id, created.id);
        assert!(
            search_notes(&lib, "Tacoma", None)
                .await
                .unwrap()
                .is_empty()
        );
        let hits = search_notes(&lib, "Gesserit", None).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].item, "Frank Herbert");

        // Category-scoped list & search.
        assert_eq!(list_notes(&lib, None).await.unwrap().len(), 3);
        assert_eq!(list_notes(&lib, Some("tags")).await.unwrap().len(), 1);
        assert!(search_notes(&lib, "Gesserit", Some("tags")).await.unwrap().is_empty());

        // Item-name search finds note even when item name isn't in doc body.
        let by_item = search_notes(&lib, "Sci-Fi", None).await.unwrap();
        assert_eq!(by_item.len(), 1);
        assert_eq!(by_item[0].category, "tags");

        // Delete removes row and FTS entry.
        assert!(delete_note(&lib, "authors", "Frank Herbert").await.unwrap());
        assert!(get_note(&lib, "authors", "Frank Herbert").await.unwrap().is_none());
        assert!(search_notes(&lib, "Gesserit", None).await.unwrap().is_empty());
        assert_eq!(list_notes(&lib, None).await.unwrap().len(), 2);
    }
}
