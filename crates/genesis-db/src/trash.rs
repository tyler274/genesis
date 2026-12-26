//! Soft-delete Trash and Restore backed by a typed SeaORM 2.0 table (`calibre_rs_trash`)
//! and Calibre's standard `.caltrash/` directory inside the library root.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter,
    QueryOrder, Set, Statement,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::custom_columns::CustomColumnValue;
use crate::entities::{books, data, sqlite_master};
use crate::error::{Error, Result};
use crate::library::{BookRecord, Library};
use crate::text::now_timestamp;

mod entity {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "calibre_rs_trash")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub title: String,
        pub authors_json: String,
        pub record_json: String,
        pub custom_json: String,
        pub trash_rel_path: String,
        pub deleted_at: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// Summary snapshot of a soft-deleted book stored in the library trash.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrashedBook {
    pub id: i64,
    pub title: String,
    pub authors: Vec<String>,
    pub tags: Vec<String>,
    pub series: Option<String>,
    pub series_index: f64,
    pub publisher: Option<String>,
    pub formats: Vec<String>,
    pub original_path: String,
    pub trash_rel_path: String,
    pub uuid: Option<String>,
    pub has_cover: bool,
    pub deleted_at: String,
}

impl TrashedBook {
    fn from_model(row: entity::Model) -> Result<Self> {
        let record: BookRecord = serde_json::from_str(&row.record_json)?;
        Ok(Self {
            id: row.id,
            title: record.title,
            authors: record.authors,
            tags: record.tags,
            series: record.series,
            series_index: record.series_index,
            publisher: record.publisher,
            formats: record.formats.into_iter().map(|f| f.format).collect(),
            original_path: record.path,
            trash_rel_path: row.trash_rel_path,
            uuid: record.uuid,
            has_cover: record.has_cover,
            deleted_at: row.deleted_at,
        })
    }
}

async fn ensure_trash_table(lib: &Library) -> Result<()> {
    lib.db()
        .execute_raw(Statement::from_string(
            DbBackend::Sqlite,
            r#"CREATE TABLE IF NOT EXISTS calibre_rs_trash (
                id INTEGER PRIMARY KEY NOT NULL,
                title TEXT NOT NULL,
                authors_json TEXT NOT NULL,
                record_json TEXT NOT NULL,
                custom_json TEXT NOT NULL,
                trash_rel_path TEXT NOT NULL,
                deleted_at TEXT NOT NULL
            )"#
            .to_string(),
        ))
        .await?;
    Ok(())
}

async fn trash_table_exists(lib: &Library) -> Result<bool> {
    Ok(sqlite_master::Entity::find()
        .filter(sqlite_master::Column::Name.eq("calibre_rs_trash"))
        .one(lib.db())
        .await?
        .is_some())
}

/// Move a book to `.caltrash/` and record its metadata & custom column snapshot in `calibre_rs_trash`.
pub async fn move_book_to_trash(lib: &Library, book_id: i64) -> Result<TrashedBook> {
    ensure_trash_table(lib).await?;
    let book = lib.get_book(book_id).await?;

    // Snapshot custom column values before cascading delete clears link tables.
    let mut custom_values: BTreeMap<String, CustomColumnValue> = BTreeMap::new();
    if let Ok(cols) = lib.list_custom_columns().await {
        for col in cols {
            if let Ok(map) = lib.get_custom_values(&col.label).await
                && let Some(val) = map.get(&book_id)
            {
                custom_values.insert(col.label, val.clone());
            }
        }
    }

    let trash_root = lib.root().join(".caltrash");
    let base_name = format!("{book_id}");
    let trash_rel_path = if !trash_root.join(&base_name).exists() {
        format!(".caltrash/{base_name}")
    } else {
        let suffix = &Uuid::new_v4().simple().to_string()[..8];
        format!(".caltrash/{book_id}-{suffix}")
    };
    let src_dir = lib.root().join(&book.path);
    let dst_dir = lib.root().join(&trash_rel_path);
    let moved_files = if !book.path.is_empty() && src_dir.is_dir() {
        fs::create_dir_all(&trash_root)?;
        move_dir_recursive(&src_dir, &dst_dir)?;
        true
    } else {
        false
    };

    let deleted_at = now_timestamp();
    let record_json = serde_json::to_string(&book)?;
    let authors_json = serde_json::to_string(&book.authors)?;
    let custom_json = serde_json::to_string(&custom_values)?;

    // Replace any stale entry with the same ID before inserting.
    entity::Entity::delete_by_id(book_id).exec(lib.db()).await?;
    let inserted = entity::ActiveModel {
        id: Set(book_id),
        title: Set(book.title.clone()),
        authors_json: Set(authors_json),
        record_json: Set(record_json),
        custom_json: Set(custom_json),
        trash_rel_path: Set(trash_rel_path),
        deleted_at: Set(deleted_at),
    }
    .insert(lib.db())
    .await?;

    if let Err(err) = lib.remove_book(book_id, false).await {
        // Best-effort rollback so files stay paired with the DB row on error.
        let _ = entity::Entity::delete_by_id(book_id).exec(lib.db()).await;
        if moved_files {
            let _ = move_dir_recursive(&dst_dir, &src_dir);
        }
        return Err(err);
    }

    if moved_files && let Some(parent) = src_dir.parent()
        && parent != lib.root()
            && parent.is_dir()
            && fs::read_dir(parent)
                .ok()
                .and_then(|mut it| it.next())
                .is_none()
        {
            let _ = fs::remove_dir(parent);
        }

    TrashedBook::from_model(inserted)
}

/// List all soft-deleted books currently in the library trash (most recently deleted first).
pub async fn list_trash(lib: &Library) -> Result<Vec<TrashedBook>> {
    if !trash_table_exists(lib).await? {
        return Ok(Vec::new());
    }
    let rows = entity::Entity::find()
        .order_by_desc(entity::Column::DeletedAt)
        .order_by_desc(entity::Column::Id)
        .all(lib.db())
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(TrashedBook::from_model(row)?);
    }
    Ok(out)
}

/// Restore a soft-deleted book from `.caltrash/` back into the library database and filesystem.
pub async fn restore_book_from_trash(lib: &Library, book_id: i64) -> Result<BookRecord> {
    if !trash_table_exists(lib).await? {
        return Err(Error::BookNotFound(book_id));
    }
    let row = entity::Entity::find_by_id(book_id)
        .one(lib.db())
        .await?
        .ok_or(Error::BookNotFound(book_id))?;

    let snapshot: BookRecord = serde_json::from_str(&row.record_json)?;
    let custom_values: BTreeMap<String, CustomColumnValue> =
        serde_json::from_str(&row.custom_json).unwrap_or_default();

    let restored = lib.restore_book_record(&snapshot).await?;
    let restored_id = restored.id;

    // Move files back from `.caltrash/` into the restored book folder.
    let trash_dir = lib.root().join(&row.trash_rel_path);
    let dest_dir = lib.root().join(&restored.path);
    fs::create_dir_all(&dest_dir)?;
    if trash_dir.is_dir() {
        move_dir_contents(&trash_dir, &dest_dir)?;
        let _ = fs::remove_dir_all(&trash_dir);
    }

    // Re-register all attached format files in the `data` table.
    let mut has_cover = false;
    for fmt in &snapshot.formats {
        let ext = fmt.format.to_ascii_lowercase();
        let file_path = dest_dir.join(format!("{}.{}", fmt.name, ext));
        if file_path.is_file() {
            let size = fs::metadata(&file_path)?.len() as i64;
            data::ActiveModel {
                book: Set(restored_id),
                format: Set(fmt.format.to_ascii_uppercase()),
                uncompressed_size: Set(size),
                name: Set(fmt.name.clone()),
                ..Default::default()
            }
            .insert(lib.db())
            .await?;
        }
    }
    if dest_dir.join("cover.jpg").is_file() {
        has_cover = true;
    }
    if has_cover != snapshot.has_cover
        && let Some(model) = books::Entity::find_by_id(restored_id).one(lib.db()).await?
    {
        let mut active: books::ActiveModel = model.into();
        active.has_cover = Set(Some(has_cover));
        active.update(lib.db()).await?;
    }

    // Restore custom column values when matching columns still exist.
    for (label, val) in custom_values {
        let _ = lib.set_custom_value(restored_id, &label, val).await;
    }

    entity::Entity::delete_by_id(book_id).exec(lib.db()).await?;
    let _ = lib.write_metadata_opf(restored_id).await?;
    lib.get_book(restored_id).await
}

fn move_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    fs::create_dir_all(dst)?;
    move_dir_contents(src, dst)?;
    fs::remove_dir_all(src)?;
    Ok(())
}

fn move_dir_contents(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            move_dir_recursive(&from, &to)?;
        } else if fs::rename(&from, &to).is_err() {
            fs::copy(&from, &to)?;
            fs::remove_file(&from)?;
        }
    }
    Ok(())
}
