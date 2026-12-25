//! Schema initialization for creating new/disposable Calibre 9.x libraries.

use sea_orm::{ActiveModelTrait, ConnectionTrait, DatabaseConnection, DbBackend, Set, Statement};
use uuid::Uuid;

use crate::entities::library_id;
use crate::error::Result;

const CALIBRE_SCHEMA_SQL: &str = include_str!("../sql/metadata_sqlite.sql");

/// Initialize an empty `metadata.db` with the full Calibre 9.x schema (v28)
/// and insert a fresh `library_id` UUID row.
pub async fn init_calibre_schema(db: &DatabaseConnection) -> Result<()> {
    db.execute_raw(Statement::from_string(
        DbBackend::Sqlite,
        CALIBRE_SCHEMA_SQL.to_string(),
    ))
    .await?;

    let lid = library_id::ActiveModel {
        uuid: Set(Uuid::new_v4().to_string()),
        ..Default::default()
    };
    lid.insert(db).await?;
    Ok(())
}
