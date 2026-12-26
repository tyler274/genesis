//! Typed SeaORM 2.0 auth, session, and cross-device Whispersync reading position store.

use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use chrono::{DateTime, Utc};
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, DatabaseConnection, EntityTrait,
    PaginatorTrait, QueryFilter, QueryOrder, SqlxSqliteConnector, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod users {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "users")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(unique)]
        pub username: String,
        pub password_hash: String,
        pub role: String,
        pub created_at: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(has_many = "super::sessions::Entity")]
        Sessions,
        #[sea_orm(has_many = "super::reading_positions::Entity")]
        ReadingPositions,
        #[sea_orm(has_many = "super::annotations::Entity")]
        Annotations,
    }

    impl Related<super::sessions::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Sessions.def()
        }
    }

    impl Related<super::reading_positions::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::ReadingPositions.def()
        }
    }

    impl Related<super::annotations::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Annotations.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod sessions {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "sessions")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub user_id: i64,
        #[sea_orm(unique)]
        pub token_hash: String,
        pub expires_at: String,
        pub revoked_at: Option<String>,
        pub created_at: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::users::Entity",
            from = "Column::UserId",
            to = "super::users::Column::Id",
            on_delete = "Cascade"
        )]
        Users,
    }

    impl Related<super::users::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Users.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod reading_positions {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "reading_positions")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub user_id: i64,
        pub book_uuid: String,
        pub edition: String,
        pub recording_sha256: String,
        pub source_anchor: String,
        pub offset_ms: i64,
        pub updated_at: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::users::Entity",
            from = "Column::UserId",
            to = "super::users::Column::Id",
            on_delete = "Cascade"
        )]
        Users,
    }

    impl Related<super::users::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Users.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod annotations {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "annotations")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub user_id: i64,
        pub book_uuid: String,
        pub chapter_index: i64,
        pub start_offset: i64,
        pub end_offset: i64,
        pub color: String,
        pub kind: String,
        pub quote: String,
        pub note: String,
        pub created_at: String,
        pub updated_at: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::users::Entity",
            from = "Column::UserId",
            to = "super::users::Column::Id",
            on_delete = "Cascade"
        )]
        Users,
    }

    impl Related<super::users::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Users.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod server_meta {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "server_meta")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub key: String,
        pub value: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod user_voice_profiles {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "user_voice_profiles")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub user_id: i64,
        pub name: String,
        pub description: Option<String>,
        pub language: String,
        pub supported_engines_json: String,
        pub composite_path: String,
        pub transcript: String,
        pub total_duration_ms: i64,
        pub sha256: String,
        pub is_default: i64,
        pub created_at: String,
        pub updated_at: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::users::Entity",
            from = "Column::UserId",
            to = "super::users::Column::Id",
            on_delete = "Cascade"
        )]
        Users,
        #[sea_orm(has_many = "super::user_voice_samples::Entity")]
        Samples,
    }

    impl Related<super::users::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Users.def()
        }
    }

    impl Related<super::user_voice_samples::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Samples.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod user_voice_samples {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "user_voice_samples")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub voice_id: String,
        pub label: String,
        pub sample_path: String,
        pub transcript: String,
        pub duration_ms: i64,
        pub created_at: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::user_voice_profiles::Entity",
            from = "Column::VoiceId",
            to = "super::user_voice_profiles::Column::Id",
            on_delete = "Cascade"
        )]
        Profile,
    }

    impl Related<super::user_voice_profiles::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Profile.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod media_server_connections {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "media_server_connections")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub user_id: i64,
        pub name: String,
        pub kind: String,
        pub base_url: String,
        pub api_token: String,
        pub remote_user_id: Option<String>,
        pub sync_direction: String,
        pub enabled: i64,
        pub created_at: String,
        pub updated_at: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::users::Entity",
            from = "Column::UserId",
            to = "super::users::Column::Id",
            on_delete = "Cascade"
        )]
        Users,
    }

    impl Related<super::users::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Users.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod library_categories {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "library_categories")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub user_id: i64,
        pub name: String,
        pub sort_order: i32,
        pub flags: i64,
        pub created_at: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::users::Entity",
            from = "Column::UserId",
            to = "super::users::Column::Id",
            on_delete = "Cascade"
        )]
        Users,
        #[sea_orm(has_many = "super::book_categories::Entity")]
        BookCategories,
    }

    impl Related<super::users::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Users.def()
        }
    }

    impl Related<super::book_categories::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::BookCategories.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod book_categories {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "book_categories")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub user_id: i64,
        pub book_uuid: String,
        pub category_id: i64,
        pub created_at: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::users::Entity",
            from = "Column::UserId",
            to = "super::users::Column::Id",
            on_delete = "Cascade"
        )]
        Users,
        #[sea_orm(
            belongs_to = "super::library_categories::Entity",
            from = "Column::CategoryId",
            to = "super::library_categories::Column::Id",
            on_delete = "Cascade"
        )]
        Category,
    }

    impl Related<super::users::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Users.def()
        }
    }

    impl Related<super::library_categories::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Category.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod chapter_states {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "chapter_states")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub user_id: i64,
        pub book_uuid: String,
        pub is_read: i64,
        pub is_bookmarked: i64,
        pub last_page_read: i64,
        pub total_pages: i64,
        pub scanlator: Option<String>,
        pub updated_at: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::users::Entity",
            from = "Column::UserId",
            to = "super::users::Column::Id",
            on_delete = "Cascade"
        )]
        Users,
    }

    impl Related<super::users::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Users.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod tracker_links {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "tracker_links")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub user_id: i64,
        pub book_uuid: String,
        pub series_name: Option<String>,
        pub service: String,
        pub remote_id: String,
        pub remote_title: Option<String>,
        pub remote_url: Option<String>,
        pub status: String,
        pub last_chapter_read: f64,
        pub total_chapters: Option<i64>,
        pub score: Option<f64>,
        pub started_at: Option<String>,
        pub finished_at: Option<String>,
        pub updated_at: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::users::Entity",
            from = "Column::UserId",
            to = "super::users::Column::Id",
            on_delete = "Cascade"
        )]
        Users,
    }

    impl Related<super::users::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Users.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

const JWT_SECRET_META_KEY: &str = "jwt_secret_hex";

/// Errors returned by [`AuthDb`].
#[derive(Debug, thiserror::Error)]
pub enum AuthDbError {
    #[error("database error: {0}")]
    Db(#[from] sea_orm::DbErr),
    #[error("sqlx error: {0}")]
    Sqlx(#[from] sea_orm::sqlx::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("password hashing failed: {0}")]
    PasswordHash(String),
    #[error("username already exists: {0}")]
    UserExists(String),
    #[error("invalid role: {0}")]
    InvalidRole(String),
    #[error("invalid timestamp: {0}")]
    InvalidTimestamp(String),
    #[error("invalid secret: {0}")]
    InvalidSecret(String),
    #[error("invalid annotation: {0}")]
    InvalidAnnotation(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("conflict: {0}")]
    Conflict(String),
}

/// Public user projection (never exposes `password_hash`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserInfo {
    pub id: i64,
    pub username: String,
    pub role: String,
    pub created_at: String,
}

impl From<users::Model> for UserInfo {
    fn from(m: users::Model) -> Self {
        Self {
            id: m.id,
            username: m.username,
            role: m.role,
            created_at: m.created_at,
        }
    }
}

/// Stored Whispersync reading position record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReadingPositionRecord {
    pub id: i64,
    pub user_id: i64,
    pub book_uuid: String,
    pub edition: String,
    pub recording_sha256: String,
    pub source_anchor: String,
    pub offset_ms: i64,
    pub updated_at: String,
}

impl From<reading_positions::Model> for ReadingPositionRecord {
    fn from(m: reading_positions::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            book_uuid: m.book_uuid,
            edition: m.edition,
            recording_sha256: m.recording_sha256,
            source_anchor: m.source_anchor,
            offset_ms: m.offset_ms,
            updated_at: m.updated_at,
        }
    }
}

/// Input payload for monotonic Whispersync position upsert.
#[derive(Debug, Clone, Deserialize)]
pub struct UpsertPositionInput {
    pub edition: String,
    pub recording_sha256: String,
    pub source_anchor: String,
    pub offset_ms: i64,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub force: bool,
}

/// Outcome of a monotonic Whispersync upsert.
#[derive(Debug, Clone, Serialize)]
pub struct UpsertPositionOutcome {
    pub position: ReadingPositionRecord,
    pub applied: bool,
}

/// Stored highlight, bookmark, or margin note record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AnnotationRecord {
    pub id: i64,
    pub user_id: i64,
    pub book_uuid: String,
    pub chapter_index: i64,
    pub start_offset: i64,
    pub end_offset: i64,
    pub color: String,
    pub kind: String,
    pub quote: String,
    pub note: String,
    pub created_at: String,
    pub updated_at: String,
}

impl From<annotations::Model> for AnnotationRecord {
    fn from(m: annotations::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            book_uuid: m.book_uuid,
            chapter_index: m.chapter_index,
            start_offset: m.start_offset,
            end_offset: m.end_offset,
            color: m.color,
            kind: m.kind,
            quote: m.quote,
            note: m.note,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

/// Input payload for creating a new annotation.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateAnnotationInput {
    #[serde(default)]
    pub chapter_index: i64,
    #[serde(default)]
    pub start_offset: i64,
    #[serde(default)]
    pub end_offset: i64,
    #[serde(default = "default_annotation_color")]
    pub color: String,
    #[serde(default = "default_annotation_kind")]
    pub kind: String,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub note: String,
}

fn default_annotation_color() -> String {
    "yellow".to_string()
}

fn default_annotation_kind() -> String {
    "highlight".to_string()
}

fn validate_annotation_color(raw: &str) -> Result<String, AuthDbError> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "yellow" | "green" | "blue" | "pink" => Ok(lower),
        _ => Err(AuthDbError::InvalidAnnotation(format!(
            "color must be one of yellow|green|blue|pink, got '{raw}'"
        ))),
    }
}

fn validate_annotation_kind(raw: &str) -> Result<String, AuthDbError> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "highlight" | "bookmark" | "note" => Ok(lower),
        _ => Err(AuthDbError::InvalidAnnotation(format!(
            "kind must be one of highlight|bookmark|note, got '{raw}'"
        ))),
    }
}

/// Computes lowercase hex SHA-256 hash of a raw token string.
pub fn hash_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hex::encode(hasher.finalize())
}

/// Hashes a plaintext password using Argon2id with a random salt.
pub fn hash_password(password: &str) -> Result<String, AuthDbError> {
    let mut salt_bytes = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|e| AuthDbError::PasswordHash(e.to_string()))?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| AuthDbError::PasswordHash(e.to_string()))
}

static DUMMY_PASSWORD_HASH: LazyLock<String> = LazyLock::new(|| {
    let salt = SaltString::encode_b64(&[0x42u8; 16]).expect("valid static salt");
    Argon2::default()
        .hash_password(b"calibre-rs-dummy-timing-equalization", &salt)
        .expect("dummy argon2id hash")
        .to_string()
});

/// Verifies a plaintext password against a stored Argon2id PHC hash string.
pub fn verify_password(password: &str, phc_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

fn parse_rfc3339_utc(ts: &str) -> Result<DateTime<Utc>, AuthDbError> {
    DateTime::parse_from_rfc3339(ts)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| AuthDbError::InvalidTimestamp(format!("{ts}: {e}")))
}

/// SeaORM 2.0 store for users, sessions, JWT secret persistence, and Whispersync anchors.
#[derive(Clone)]
pub struct AuthDb {
    db: DatabaseConnection,
    jwt_secret: Vec<u8>,
}

/// Input payload for creating or updating a user cloned voice profile row.
#[derive(Debug, Clone)]
pub struct UpsertUserVoiceInput {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub language: String,
    pub supported_engines: Vec<String>,
    pub composite_path: String,
    pub transcript: String,
    pub total_duration_ms: i64,
    pub sha256: String,
    pub is_default: bool,
}

/// Stored user cloned voice profile row (projected for API responses).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserVoiceProfileRecord {
    pub id: String,
    pub user_id: i64,
    pub name: String,
    pub description: Option<String>,
    pub language: String,
    pub supported_engines: Vec<String>,
    pub composite_path: String,
    pub transcript: String,
    pub total_duration_ms: i64,
    pub sha256: String,
    pub is_default: bool,
    pub sample_count: usize,
    pub created_at: String,
    pub updated_at: String,
}

/// Stored sample row attached to a user cloned voice profile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserVoiceSampleRecord {
    pub id: i64,
    pub voice_id: String,
    pub label: String,
    pub sample_path: String,
    pub transcript: String,
    pub duration_ms: i64,
    pub created_at: String,
}

impl From<user_voice_samples::Model> for UserVoiceSampleRecord {
    fn from(m: user_voice_samples::Model) -> Self {
        Self {
            id: m.id,
            voice_id: m.voice_id,
            label: m.label,
            sample_path: m.sample_path,
            transcript: m.transcript,
            duration_ms: m.duration_ms,
            created_at: m.created_at,
        }
    }
}

/// Stored home media server connection (internal, holds raw `api_token`).
#[derive(Debug, Clone)]
pub struct MediaServerConnectionRecord {
    pub id: String,
    pub user_id: i64,
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub api_token: String,
    pub remote_user_id: Option<String>,
    pub sync_direction: String,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

impl From<media_server_connections::Model> for MediaServerConnectionRecord {
    fn from(m: media_server_connections::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            name: m.name,
            kind: m.kind,
            base_url: m.base_url,
            api_token: m.api_token,
            remote_user_id: m.remote_user_id,
            sync_direction: m.sync_direction,
            enabled: m.enabled != 0,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

/// Input payload for creating/saving a home media server connection.
#[derive(Debug, Clone)]
pub struct CreateMediaServerInput {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub api_token: String,
    pub remote_user_id: Option<String>,
    pub sync_direction: String,
    pub enabled: bool,
}

/// Stored user-defined library category (Mihon collection/shelf).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LibraryCategoryRecord {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    pub sort_order: i32,
    pub flags: i64,
    pub created_at: String,
}

impl From<library_categories::Model> for LibraryCategoryRecord {
    fn from(m: library_categories::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            name: m.name,
            sort_order: m.sort_order,
            flags: m.flags,
            created_at: m.created_at,
        }
    }
}

/// Stored membership link assigning a book UUID to a user category.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BookCategoryRecord {
    pub id: i64,
    pub user_id: i64,
    pub book_uuid: String,
    pub category_id: i64,
    pub created_at: String,
}

impl From<book_categories::Model> for BookCategoryRecord {
    fn from(m: book_categories::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            book_uuid: m.book_uuid,
            category_id: m.category_id,
            created_at: m.created_at,
        }
    }
}

/// Stored per-chapter/volume reading state for `(user_id, book_uuid)`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChapterStateRecord {
    pub id: i64,
    pub user_id: i64,
    pub book_uuid: String,
    pub is_read: bool,
    pub is_bookmarked: bool,
    pub last_page_read: i64,
    pub total_pages: i64,
    pub scanlator: Option<String>,
    pub updated_at: String,
}

impl From<chapter_states::Model> for ChapterStateRecord {
    fn from(m: chapter_states::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            book_uuid: m.book_uuid,
            is_read: m.is_read != 0,
            is_bookmarked: m.is_bookmarked != 0,
            last_page_read: m.last_page_read,
            total_pages: m.total_pages,
            scanlator: m.scanlator,
            updated_at: m.updated_at,
        }
    }
}

/// Partial update payload for upserting a chapter state record.
#[derive(Debug, Clone, Default)]
pub struct UpsertChapterStateInput {
    pub is_read: Option<bool>,
    pub is_bookmarked: Option<bool>,
    pub last_page_read: Option<i64>,
    pub total_pages: Option<i64>,
    pub scanlator: Option<Option<String>>,
    pub updated_at: Option<String>,
}

/// Stored external manga tracker link (AniList, MAL, Kitsu, etc.).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrackerLinkRecord {
    pub id: i64,
    pub user_id: i64,
    pub book_uuid: String,
    pub series_name: Option<String>,
    pub service: String,
    pub remote_id: String,
    pub remote_title: Option<String>,
    pub remote_url: Option<String>,
    pub status: String,
    pub last_chapter_read: f64,
    pub total_chapters: Option<i64>,
    pub score: Option<f64>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub updated_at: String,
}

impl From<tracker_links::Model> for TrackerLinkRecord {
    fn from(m: tracker_links::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            book_uuid: m.book_uuid,
            series_name: m.series_name,
            service: m.service,
            remote_id: m.remote_id,
            remote_title: m.remote_title,
            remote_url: m.remote_url,
            status: m.status,
            last_chapter_read: m.last_chapter_read,
            total_chapters: m.total_chapters,
            score: m.score,
            started_at: m.started_at,
            finished_at: m.finished_at,
            updated_at: m.updated_at,
        }
    }
}

/// Input payload for creating an external tracker link.
#[derive(Debug, Clone)]
pub struct CreateTrackerLinkInput {
    pub book_uuid: String,
    pub series_name: Option<String>,
    pub service: String,
    pub remote_id: String,
    pub remote_title: Option<String>,
    pub remote_url: Option<String>,
    pub status: String,
    pub last_chapter_read: f64,
    pub total_chapters: Option<i64>,
    pub score: Option<f64>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub updated_at: Option<String>,
}

/// Partial update payload for patching an external tracker link.
#[derive(Debug, Clone, Default)]
pub struct UpdateTrackerLinkInput {
    pub remote_title: Option<Option<String>>,
    pub remote_url: Option<Option<String>>,
    pub status: Option<String>,
    pub last_chapter_read: Option<f64>,
    pub total_chapters: Option<Option<i64>>,
    pub score: Option<Option<f64>>,
    pub started_at: Option<Option<String>>,
    pub finished_at: Option<Option<String>>,
}

fn parse_engines_json(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_else(|_| {
        vec![
            "omnivoice".to_string(),
            "qwen3_tts_1_7b".to_string(),
            "qwen3_tts_0_6b".to_string(),
        ]
    })
}

impl AuthDb {
    /// Opens or creates `auth.db` at `path`, runs schema initialization, and loads/generates
    /// the persisted HS256 JWT signing secret.
    pub async fn open(path: &Path) -> Result<Self, AuthDbError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(std::time::Duration::from_secs(5));

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;

        let db = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);
        init_schema(&db).await?;
        let jwt_secret = load_or_create_jwt_secret(&db).await?;
        Ok(Self { db, jwt_secret })
    }

    /// Returns the HS256 JWT signing secret bytes.
    pub fn jwt_secret(&self) -> &[u8] {
        &self.jwt_secret
    }

    /// Returns the total number of registered users.
    pub async fn user_count(&self) -> Result<u64, AuthDbError> {
        Ok(users::Entity::find().count(&self.db).await?)
    }

    /// Creates a new user with an Argon2id password hash.
    pub async fn create_user(
        &self,
        username: &str,
        password: &str,
        role: &str,
    ) -> Result<UserInfo, AuthDbError> {
        if role != "admin" && role != "member" {
            return Err(AuthDbError::InvalidRole(role.to_string()));
        }
        let existing = users::Entity::find()
            .filter(users::Column::Username.eq(username))
            .one(&self.db)
            .await?;
        if existing.is_some() {
            return Err(AuthDbError::UserExists(username.to_string()));
        }
        let password_hash = hash_password(password)?;
        let now = Utc::now().to_rfc3339();
        let active = users::ActiveModel {
            id: Default::default(),
            username: Set(username.to_string()),
            password_hash: Set(password_hash),
            role: Set(role.to_string()),
            created_at: Set(now),
        };
        let model = active.insert(&self.db).await?;
        Ok(model.into())
    }

    /// Verifies `username` + `password` against Argon2id hash.
    pub async fn verify_credentials(
        &self,
        username: &str,
        password: &str,
    ) -> Result<Option<UserInfo>, AuthDbError> {
        let Some(model) = users::Entity::find()
            .filter(users::Column::Username.eq(username))
            .one(&self.db)
            .await?
        else {
            // Perform a constant-cost dummy Argon2id verify so unknown usernames
            // do not return orders of magnitude faster than wrong-password checks.
            let _ = verify_password(password, &DUMMY_PASSWORD_HASH);
            return Ok(None);
        };
        if verify_password(password, &model.password_hash) {
            Ok(Some(model.into()))
        } else {
            Ok(None)
        }
    }

    /// Looks up a user by ID.
    pub async fn get_user_by_id(&self, id: i64) -> Result<Option<UserInfo>, AuthDbError> {
        Ok(users::Entity::find_by_id(id)
            .one(&self.db)
            .await?
            .map(Into::into))
    }

    /// Returns the idempotent local single-user desktop principal (`username = "local"`,
    /// `role = "admin"`), creating it with a random unguessable password hash on first call.
    ///
    /// Intended strictly for `auth_required == false` (local loopback / `--no-auth`) mode so
    /// single-user API routes backed by `AuthDb` work without interactive login.
    pub async fn ensure_local_desktop_user(&self) -> Result<UserInfo, AuthDbError> {
        if let Some(existing) = users::Entity::find()
            .filter(users::Column::Username.eq("local"))
            .one(&self.db)
            .await?
        {
            return Ok(existing.into());
        }
        // Random UUID password ensures the row cannot be logged into with a known credential
        // if the server is later restarted with `auth_required = true`.
        let random_secret = uuid::Uuid::new_v4().to_string();
        match self.create_user("local", &random_secret, "admin").await {
            Ok(user) => Ok(user),
            Err(AuthDbError::UserExists(_)) => {
                let existing = users::Entity::find()
                    .filter(users::Column::Username.eq("local"))
                    .one(&self.db)
                    .await?
                    .ok_or_else(|| AuthDbError::UserExists("local".to_string()))?;
                Ok(existing.into())
            }
            Err(err) => Err(err),
        }
    }

    /// Persists a newly issued session keyed by SHA-256 `token_hash`.
    pub async fn create_session(
        &self,
        user_id: i64,
        token_hash: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<(), AuthDbError> {
        let now = Utc::now().to_rfc3339();
        let active = sessions::ActiveModel {
            id: Default::default(),
            user_id: Set(user_id),
            token_hash: Set(token_hash.to_string()),
            expires_at: Set(expires_at.to_rfc3339()),
            revoked_at: Set(None),
            created_at: Set(now),
        };
        active.insert(&self.db).await?;
        Ok(())
    }

    /// Returns true if a session exists, has not been revoked, and has not expired.
    pub async fn is_session_active(&self, token_hash: &str) -> Result<bool, AuthDbError> {
        let Some(sess) = sessions::Entity::find()
            .filter(sessions::Column::TokenHash.eq(token_hash))
            .one(&self.db)
            .await?
        else {
            return Ok(false);
        };
        if sess.revoked_at.is_some() {
            return Ok(false);
        }
        let Ok(expires_at) = parse_rfc3339_utc(&sess.expires_at) else {
            return Ok(false);
        };
        Ok(expires_at > Utc::now())
    }

    /// Marks the session matching `token_hash` as revoked. Returns true if a row was updated.
    pub async fn revoke_session(&self, token_hash: &str) -> Result<bool, AuthDbError> {
        let Some(sess) = sessions::Entity::find()
            .filter(sessions::Column::TokenHash.eq(token_hash))
            .one(&self.db)
            .await?
        else {
            return Ok(false);
        };
        let mut active: sessions::ActiveModel = sess.into();
        active.revoked_at = Set(Some(Utc::now().to_rfc3339()));
        active.update(&self.db).await?;
        Ok(true)
    }

    /// Lists all saved edition anchors for `(user_id, book_uuid)`.
    pub async fn get_positions(
        &self,
        user_id: i64,
        book_uuid: &str,
    ) -> Result<Vec<ReadingPositionRecord>, AuthDbError> {
        let rows = reading_positions::Entity::find()
            .filter(reading_positions::Column::UserId.eq(user_id))
            .filter(reading_positions::Column::BookUuid.eq(book_uuid))
            .order_by_desc(reading_positions::Column::UpdatedAt)
            .all(&self.db)
            .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Atomic monotonic upsert keyed by `(user_id, book_uuid, edition)`.
    ///
    /// Never clobbers a row whose `updated_at` is strictly newer than the incoming
    /// timestamp unless `input.force` is `true`.
    pub async fn upsert_position(
        &self,
        user_id: i64,
        book_uuid: &str,
        input: UpsertPositionInput,
    ) -> Result<UpsertPositionOutcome, AuthDbError> {
        let incoming_dt = match input.updated_at.as_deref() {
            Some(ts) => parse_rfc3339_utc(ts)?,
            None => Utc::now(),
        };
        let incoming_ts = incoming_dt.to_rfc3339();

        let txn = self.db.begin().await?;
        let existing = reading_positions::Entity::find()
            .filter(reading_positions::Column::UserId.eq(user_id))
            .filter(reading_positions::Column::BookUuid.eq(book_uuid))
            .filter(reading_positions::Column::Edition.eq(&input.edition))
            .one(&txn)
            .await?;

        let outcome = match existing {
            Some(row) => {
                let current_dt = parse_rfc3339_utc(&row.updated_at).unwrap_or(incoming_dt);
                if !input.force && current_dt > incoming_dt {
                    UpsertPositionOutcome {
                        position: row.into(),
                        applied: false,
                    }
                } else {
                    let mut active: reading_positions::ActiveModel = row.into();
                    active.recording_sha256 = Set(input.recording_sha256);
                    active.source_anchor = Set(input.source_anchor);
                    active.offset_ms = Set(input.offset_ms);
                    active.updated_at = Set(incoming_ts);
                    let updated = active.update(&txn).await?;
                    UpsertPositionOutcome {
                        position: updated.into(),
                        applied: true,
                    }
                }
            }
            None => {
                let active = reading_positions::ActiveModel {
                    id: Default::default(),
                    user_id: Set(user_id),
                    book_uuid: Set(book_uuid.to_string()),
                    edition: Set(input.edition),
                    recording_sha256: Set(input.recording_sha256),
                    source_anchor: Set(input.source_anchor),
                    offset_ms: Set(input.offset_ms),
                    updated_at: Set(incoming_ts),
                };
                let inserted = active.insert(&txn).await?;
                UpsertPositionOutcome {
                    position: inserted.into(),
                    applied: true,
                }
            }
        };

        txn.commit().await?;
        Ok(outcome)
    }

    /// Lists all annotations for `(user_id, book_uuid)` ordered by chapter and start offset.
    pub async fn list_annotations(
        &self,
        user_id: i64,
        book_uuid: &str,
    ) -> Result<Vec<AnnotationRecord>, AuthDbError> {
        let rows = annotations::Entity::find()
            .filter(annotations::Column::UserId.eq(user_id))
            .filter(annotations::Column::BookUuid.eq(book_uuid))
            .order_by_asc(annotations::Column::ChapterIndex)
            .order_by_asc(annotations::Column::StartOffset)
            .order_by_asc(annotations::Column::Id)
            .all(&self.db)
            .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Validates and persists a new highlight, bookmark, or note for `(user_id, book_uuid)`.
    pub async fn create_annotation(
        &self,
        user_id: i64,
        book_uuid: &str,
        input: CreateAnnotationInput,
    ) -> Result<AnnotationRecord, AuthDbError> {
        let color = validate_annotation_color(&input.color)?;
        let kind = validate_annotation_kind(&input.kind)?;
        if input.chapter_index < 0 {
            return Err(AuthDbError::InvalidAnnotation(
                "chapter_index must be >= 0".to_string(),
            ));
        }
        if input.start_offset < 0 || input.end_offset < input.start_offset {
            return Err(AuthDbError::InvalidAnnotation(
                "offsets must satisfy 0 <= start_offset <= end_offset".to_string(),
            ));
        }
        let now = Utc::now().to_rfc3339();
        let active = annotations::ActiveModel {
            id: Default::default(),
            user_id: Set(user_id),
            book_uuid: Set(book_uuid.to_string()),
            chapter_index: Set(input.chapter_index),
            start_offset: Set(input.start_offset),
            end_offset: Set(input.end_offset),
            color: Set(color),
            kind: Set(kind),
            quote: Set(input.quote),
            note: Set(input.note),
            created_at: Set(now.clone()),
            updated_at: Set(now),
        };
        let inserted = active.insert(&self.db).await?;
        Ok(inserted.into())
    }

    /// Lists all annotations owned by `user_id` across the entire library.
    pub async fn list_all_annotations_for_user(
        &self,
        user_id: i64,
    ) -> Result<Vec<AnnotationRecord>, AuthDbError> {
        let rows = annotations::Entity::find()
            .filter(annotations::Column::UserId.eq(user_id))
            .order_by_desc(annotations::Column::UpdatedAt)
            .order_by_desc(annotations::Column::Id)
            .all(&self.db)
            .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Inserts or updates a user cloned voice profile row (optionally clearing other defaults).
    pub async fn upsert_user_voice(
        &self,
        user_id: i64,
        input: UpsertUserVoiceInput,
    ) -> Result<UserVoiceProfileRecord, AuthDbError> {
        let now = Utc::now().to_rfc3339();
        let engines_json = serde_json::to_string(&input.supported_engines)
            .map_err(|e| AuthDbError::InvalidInput(e.to_string()))?;
        let txn = self.db.begin().await?;

        if input.is_default {
            let others = user_voice_profiles::Entity::find()
                .filter(user_voice_profiles::Column::UserId.eq(user_id))
                .all(&txn)
                .await?;
            for row in others {
                if row.id != input.id && row.is_default != 0 {
                    let mut active: user_voice_profiles::ActiveModel = row.into();
                    active.is_default = Set(0);
                    active.updated_at = Set(now.clone());
                    active.update(&txn).await?;
                }
            }
        }

        let existing = user_voice_profiles::Entity::find_by_id(input.id.clone())
            .one(&txn)
            .await?;
        let model = match existing {
            Some(row) => {
                if row.user_id != user_id {
                    return Err(AuthDbError::InvalidInput("voice profile belongs to another user".to_string()));
                }
                let mut active: user_voice_profiles::ActiveModel = row.into();
                active.name = Set(input.name);
                active.description = Set(input.description);
                active.language = Set(input.language);
                active.supported_engines_json = Set(engines_json);
                active.composite_path = Set(input.composite_path);
                active.transcript = Set(input.transcript);
                active.total_duration_ms = Set(input.total_duration_ms);
                active.sha256 = Set(input.sha256);
                active.is_default = Set(if input.is_default { 1 } else { 0 });
                active.updated_at = Set(now);
                active.update(&txn).await?
            }
            None => {
                let active = user_voice_profiles::ActiveModel {
                    id: Set(input.id),
                    user_id: Set(user_id),
                    name: Set(input.name),
                    description: Set(input.description),
                    language: Set(input.language),
                    supported_engines_json: Set(engines_json),
                    composite_path: Set(input.composite_path),
                    transcript: Set(input.transcript),
                    total_duration_ms: Set(input.total_duration_ms),
                    sha256: Set(input.sha256),
                    is_default: Set(if input.is_default { 1 } else { 0 }),
                    created_at: Set(now.clone()),
                    updated_at: Set(now),
                };
                active.insert(&txn).await?
            }
        };

        let sample_count = user_voice_samples::Entity::find()
            .filter(user_voice_samples::Column::VoiceId.eq(&model.id))
            .count(&txn)
            .await? as usize;
        txn.commit().await?;

        Ok(UserVoiceProfileRecord {
            id: model.id,
            user_id: model.user_id,
            name: model.name,
            description: model.description,
            language: model.language,
            supported_engines: parse_engines_json(&model.supported_engines_json),
            composite_path: model.composite_path,
            transcript: model.transcript,
            total_duration_ms: model.total_duration_ms,
            sha256: model.sha256,
            is_default: model.is_default != 0,
            sample_count,
            created_at: model.created_at,
            updated_at: model.updated_at,
        })
    }

    /// Appends a sample row for a user cloned voice profile.
    pub async fn add_user_voice_sample(
        &self,
        voice_id: &str,
        label: &str,
        sample_path: &str,
        transcript: &str,
        duration_ms: i64,
    ) -> Result<UserVoiceSampleRecord, AuthDbError> {
        let now = Utc::now().to_rfc3339();
        let active = user_voice_samples::ActiveModel {
            id: Default::default(),
            voice_id: Set(voice_id.to_string()),
            label: Set(label.to_string()),
            sample_path: Set(sample_path.to_string()),
            transcript: Set(transcript.to_string()),
            duration_ms: Set(duration_ms),
            created_at: Set(now),
        };
        Ok(active.insert(&self.db).await?.into())
    }

    /// Lists all user cloned voice profiles (if `user_id` is `Some`, scoped to that user).
    pub async fn list_user_voices(
        &self,
        user_id: Option<i64>,
    ) -> Result<Vec<UserVoiceProfileRecord>, AuthDbError> {
        let mut query = user_voice_profiles::Entity::find();
        if let Some(uid) = user_id {
            query = query.filter(user_voice_profiles::Column::UserId.eq(uid));
        }
        let rows = query
            .order_by_asc(user_voice_profiles::Column::CreatedAt)
            .all(&self.db)
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for m in rows {
            let sample_count = user_voice_samples::Entity::find()
                .filter(user_voice_samples::Column::VoiceId.eq(&m.id))
                .count(&self.db)
                .await? as usize;
            out.push(UserVoiceProfileRecord {
                id: m.id,
                user_id: m.user_id,
                name: m.name,
                description: m.description,
                language: m.language,
                supported_engines: parse_engines_json(&m.supported_engines_json),
                composite_path: m.composite_path,
                transcript: m.transcript,
                total_duration_ms: m.total_duration_ms,
                sha256: m.sha256,
                is_default: m.is_default != 0,
                sample_count,
                created_at: m.created_at,
                updated_at: m.updated_at,
            });
        }
        Ok(out)
    }

    /// Fetches a single user cloned voice profile and its ordered sample rows.
    pub async fn get_user_voice(
        &self,
        voice_id: &str,
    ) -> Result<Option<(UserVoiceProfileRecord, Vec<UserVoiceSampleRecord>)>, AuthDbError> {
        let Some(m) = user_voice_profiles::Entity::find_by_id(voice_id.to_string())
            .one(&self.db)
            .await?
        else {
            return Ok(None);
        };
        let samples: Vec<UserVoiceSampleRecord> = user_voice_samples::Entity::find()
            .filter(user_voice_samples::Column::VoiceId.eq(voice_id))
            .order_by_asc(user_voice_samples::Column::Id)
            .all(&self.db)
            .await?
            .into_iter()
            .map(Into::into)
            .collect();
        let rec = UserVoiceProfileRecord {
            id: m.id,
            user_id: m.user_id,
            name: m.name,
            description: m.description,
            language: m.language,
            supported_engines: parse_engines_json(&m.supported_engines_json),
            composite_path: m.composite_path,
            transcript: m.transcript,
            total_duration_ms: m.total_duration_ms,
            sha256: m.sha256,
            is_default: m.is_default != 0,
            sample_count: samples.len(),
            created_at: m.created_at,
            updated_at: m.updated_at,
        };
        Ok(Some((rec, samples)))
    }

    /// Deletes a user cloned voice profile (cascading its samples). Returns `true` if deleted.
    pub async fn delete_user_voice(&self, user_id: i64, voice_id: &str) -> Result<bool, AuthDbError> {
        let res = user_voice_profiles::Entity::delete_many()
            .filter(user_voice_profiles::Column::Id.eq(voice_id))
            .filter(user_voice_profiles::Column::UserId.eq(user_id))
            .exec(&self.db)
            .await?;
        Ok(res.rows_affected > 0)
    }

    /// Lists all home media server connections configured by `user_id`.
    pub async fn list_media_servers(
        &self,
        user_id: i64,
    ) -> Result<Vec<MediaServerConnectionRecord>, AuthDbError> {
        let rows = media_server_connections::Entity::find()
            .filter(media_server_connections::Column::UserId.eq(user_id))
            .order_by_asc(media_server_connections::Column::CreatedAt)
            .all(&self.db)
            .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Fetches a single media server connection owned by `user_id`.
    pub async fn get_media_server(
        &self,
        user_id: i64,
        id: &str,
    ) -> Result<Option<MediaServerConnectionRecord>, AuthDbError> {
        Ok(media_server_connections::Entity::find()
            .filter(media_server_connections::Column::Id.eq(id))
            .filter(media_server_connections::Column::UserId.eq(user_id))
            .one(&self.db)
            .await?
            .map(Into::into))
    }

    /// Inserts a new home media server connection row.
    pub async fn create_media_server(
        &self,
        user_id: i64,
        input: CreateMediaServerInput,
    ) -> Result<MediaServerConnectionRecord, AuthDbError> {
        let now = Utc::now().to_rfc3339();
        let active = media_server_connections::ActiveModel {
            id: Set(input.id),
            user_id: Set(user_id),
            name: Set(input.name),
            kind: Set(input.kind),
            base_url: Set(input.base_url),
            api_token: Set(input.api_token),
            remote_user_id: Set(input.remote_user_id),
            sync_direction: Set(input.sync_direction),
            enabled: Set(if input.enabled { 1 } else { 0 }),
            created_at: Set(now.clone()),
            updated_at: Set(now),
        };
        Ok(active.insert(&self.db).await?.into())
    }

    /// Deletes a home media server connection owned by `user_id`. Returns `true` if deleted.
    pub async fn delete_media_server(&self, user_id: i64, id: &str) -> Result<bool, AuthDbError> {
        let res = media_server_connections::Entity::delete_many()
            .filter(media_server_connections::Column::Id.eq(id))
            .filter(media_server_connections::Column::UserId.eq(user_id))
            .exec(&self.db)
            .await?;
        Ok(res.rows_affected > 0)
    }

    /// Deletes an annotation owned by `user_id` for `book_uuid`. Returns `true` if deleted.
    pub async fn delete_annotation(
        &self,
        user_id: i64,
        book_uuid: &str,
        ann_id: i64,
    ) -> Result<bool, AuthDbError> {
        let res = annotations::Entity::delete_many()
            .filter(annotations::Column::Id.eq(ann_id))
            .filter(annotations::Column::UserId.eq(user_id))
            .filter(annotations::Column::BookUuid.eq(book_uuid))
            .exec(&self.db)
            .await?;
        Ok(res.rows_affected > 0)
    }

    // -----------------------------------------------------------------------
    // Library categories & book-category memberships (M46.2)
    // -----------------------------------------------------------------------

    /// Lists all categories owned by `user_id`, ordered by `(sort_order, id)`.
    pub async fn list_categories(
        &self,
        user_id: i64,
    ) -> Result<Vec<LibraryCategoryRecord>, AuthDbError> {
        let rows = library_categories::Entity::find()
            .filter(library_categories::Column::UserId.eq(user_id))
            .order_by_asc(library_categories::Column::SortOrder)
            .order_by_asc(library_categories::Column::Id)
            .all(&self.db)
            .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Fetches a single category owned by `user_id`.
    pub async fn get_category(
        &self,
        user_id: i64,
        category_id: i64,
    ) -> Result<Option<LibraryCategoryRecord>, AuthDbError> {
        Ok(library_categories::Entity::find_by_id(category_id)
            .filter(library_categories::Column::UserId.eq(user_id))
            .one(&self.db)
            .await?
            .map(Into::into))
    }

    /// Creates a new category owned by `user_id` (names are unique per user).
    pub async fn create_category(
        &self,
        user_id: i64,
        name: &str,
        sort_order: i32,
        flags: i64,
    ) -> Result<LibraryCategoryRecord, AuthDbError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(AuthDbError::InvalidInput(
                "category name must not be empty".to_string(),
            ));
        }
        let existing = library_categories::Entity::find()
            .filter(library_categories::Column::UserId.eq(user_id))
            .filter(library_categories::Column::Name.eq(trimmed))
            .one(&self.db)
            .await?;
        if existing.is_some() {
            return Err(AuthDbError::Conflict(format!(
                "category '{trimmed}' already exists"
            )));
        }
        let now = Utc::now().to_rfc3339();
        let active = library_categories::ActiveModel {
            id: Default::default(),
            user_id: Set(user_id),
            name: Set(trimmed.to_string()),
            sort_order: Set(sort_order),
            flags: Set(flags),
            created_at: Set(now),
        };
        Ok(active.insert(&self.db).await?.into())
    }

    /// Updates a category owned by `user_id`. Returns `None` if not found.
    pub async fn update_category(
        &self,
        user_id: i64,
        category_id: i64,
        name: Option<String>,
        sort_order: Option<i32>,
        flags: Option<i64>,
    ) -> Result<Option<LibraryCategoryRecord>, AuthDbError> {
        let Some(row) = library_categories::Entity::find_by_id(category_id)
            .filter(library_categories::Column::UserId.eq(user_id))
            .one(&self.db)
            .await?
        else {
            return Ok(None);
        };

        let mut active: library_categories::ActiveModel = row.clone().into();
        if let Some(new_name) = name {
            let trimmed = new_name.trim();
            if trimmed.is_empty() {
                return Err(AuthDbError::InvalidInput(
                    "category name must not be empty".to_string(),
                ));
            }
            if trimmed != row.name {
                let conflict = library_categories::Entity::find()
                    .filter(library_categories::Column::UserId.eq(user_id))
                    .filter(library_categories::Column::Name.eq(trimmed))
                    .one(&self.db)
                    .await?;
                if conflict.is_some() {
                    return Err(AuthDbError::Conflict(format!(
                        "category '{trimmed}' already exists"
                    )));
                }
            }
            active.name = Set(trimmed.to_string());
        }
        if let Some(order) = sort_order {
            active.sort_order = Set(order);
        }
        if let Some(f) = flags {
            active.flags = Set(f);
        }
        Ok(Some(active.update(&self.db).await?.into()))
    }

    /// Deletes a category owned by `user_id` (cascades `book_categories`).
    pub async fn delete_category(
        &self,
        user_id: i64,
        category_id: i64,
    ) -> Result<bool, AuthDbError> {
        let res = library_categories::Entity::delete_many()
            .filter(library_categories::Column::Id.eq(category_id))
            .filter(library_categories::Column::UserId.eq(user_id))
            .exec(&self.db)
            .await?;
        Ok(res.rows_affected > 0)
    }

    /// Lists all categories assigned to `(user_id, book_uuid)`, ordered by `(sort_order, id)`.
    pub async fn list_book_categories(
        &self,
        user_id: i64,
        book_uuid: &str,
    ) -> Result<Vec<LibraryCategoryRecord>, AuthDbError> {
        let links = book_categories::Entity::find()
            .filter(book_categories::Column::UserId.eq(user_id))
            .filter(book_categories::Column::BookUuid.eq(book_uuid))
            .all(&self.db)
            .await?;
        if links.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<i64> = links.into_iter().map(|l| l.category_id).collect();
        let cats = library_categories::Entity::find()
            .filter(library_categories::Column::UserId.eq(user_id))
            .filter(library_categories::Column::Id.is_in(ids))
            .order_by_asc(library_categories::Column::SortOrder)
            .order_by_asc(library_categories::Column::Id)
            .all(&self.db)
            .await?;
        Ok(cats.into_iter().map(Into::into).collect())
    }

    /// Lists all book-category membership rows owned by `user_id`.
    pub async fn list_all_book_category_links(
        &self,
        user_id: i64,
    ) -> Result<Vec<BookCategoryRecord>, AuthDbError> {
        let rows = book_categories::Entity::find()
            .filter(book_categories::Column::UserId.eq(user_id))
            .order_by_asc(book_categories::Column::Id)
            .all(&self.db)
            .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Atomically replaces the category memberships for `(user_id, book_uuid)`.
    /// Every category ID must exist and belong to `user_id`.
    pub async fn set_book_categories(
        &self,
        user_id: i64,
        book_uuid: &str,
        category_ids: &[i64],
    ) -> Result<Vec<LibraryCategoryRecord>, AuthDbError> {
        let mut unique_ids = Vec::with_capacity(category_ids.len());
        for &cid in category_ids {
            if !unique_ids.contains(&cid) {
                unique_ids.push(cid);
            }
        }

        let txn = self.db.begin().await?;
        let valid_cats = if unique_ids.is_empty() {
            Vec::new()
        } else {
            let found = library_categories::Entity::find()
                .filter(library_categories::Column::UserId.eq(user_id))
                .filter(library_categories::Column::Id.is_in(unique_ids.clone()))
                .order_by_asc(library_categories::Column::SortOrder)
                .order_by_asc(library_categories::Column::Id)
                .all(&txn)
                .await?;
            if found.len() != unique_ids.len() {
                return Err(AuthDbError::InvalidInput(
                    "one or more category_ids do not exist for this user".to_string(),
                ));
            }
            found
        };

        book_categories::Entity::delete_many()
            .filter(book_categories::Column::UserId.eq(user_id))
            .filter(book_categories::Column::BookUuid.eq(book_uuid))
            .exec(&txn)
            .await?;

        let now = Utc::now().to_rfc3339();
        for cid in &unique_ids {
            let active = book_categories::ActiveModel {
                id: Default::default(),
                user_id: Set(user_id),
                book_uuid: Set(book_uuid.to_string()),
                category_id: Set(*cid),
                created_at: Set(now.clone()),
            };
            active.insert(&txn).await?;
        }
        txn.commit().await?;
        Ok(valid_cats.into_iter().map(Into::into).collect())
    }

    // -----------------------------------------------------------------------
    // Chapter states (M46.2)
    // -----------------------------------------------------------------------

    /// Fetches the chapter state record for `(user_id, book_uuid)`.
    pub async fn get_chapter_state(
        &self,
        user_id: i64,
        book_uuid: &str,
    ) -> Result<Option<ChapterStateRecord>, AuthDbError> {
        Ok(chapter_states::Entity::find()
            .filter(chapter_states::Column::UserId.eq(user_id))
            .filter(chapter_states::Column::BookUuid.eq(book_uuid))
            .one(&self.db)
            .await?
            .map(Into::into))
    }

    /// Lists all chapter state records owned by `user_id`.
    pub async fn list_all_chapter_states(
        &self,
        user_id: i64,
    ) -> Result<Vec<ChapterStateRecord>, AuthDbError> {
        let rows = chapter_states::Entity::find()
            .filter(chapter_states::Column::UserId.eq(user_id))
            .order_by_asc(chapter_states::Column::Id)
            .all(&self.db)
            .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Upserts chapter state for `(user_id, book_uuid)`, merging only provided fields.
    /// Returns `(updated_record, transitioned_to_read)`.
    pub async fn upsert_chapter_state(
        &self,
        user_id: i64,
        book_uuid: &str,
        input: UpsertChapterStateInput,
    ) -> Result<(ChapterStateRecord, bool), AuthDbError> {
        if let Some(p) = input.last_page_read
            && p < 0
        {
            return Err(AuthDbError::InvalidInput(
                "last_page_read must be >= 0".to_string(),
            ));
        }
        if let Some(t) = input.total_pages
            && t < 0
        {
            return Err(AuthDbError::InvalidInput(
                "total_pages must be >= 0".to_string(),
            ));
        }

        let updated_at = match input.updated_at.as_deref() {
            Some(ts) => parse_rfc3339_utc(ts)?.to_rfc3339(),
            None => Utc::now().to_rfc3339(),
        };

        let txn = self.db.begin().await?;
        let existing = chapter_states::Entity::find()
            .filter(chapter_states::Column::UserId.eq(user_id))
            .filter(chapter_states::Column::BookUuid.eq(book_uuid))
            .one(&txn)
            .await?;

        let (model, prev_is_read) = match existing {
            Some(row) => {
                let prev_read = row.is_read != 0;
                let mut active: chapter_states::ActiveModel = row.into();
                if let Some(is_read) = input.is_read {
                    active.is_read = Set(if is_read { 1 } else { 0 });
                }
                if let Some(is_bookmarked) = input.is_bookmarked {
                    active.is_bookmarked = Set(if is_bookmarked { 1 } else { 0 });
                }
                if let Some(last_page) = input.last_page_read {
                    active.last_page_read = Set(last_page);
                }
                if let Some(total) = input.total_pages {
                    active.total_pages = Set(total);
                }
                if let Some(scanlator) = input.scanlator {
                    active.scanlator = Set(scanlator
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()));
                }
                active.updated_at = Set(updated_at);
                (active.update(&txn).await?, prev_read)
            }
            None => {
                let active = chapter_states::ActiveModel {
                    id: Default::default(),
                    user_id: Set(user_id),
                    book_uuid: Set(book_uuid.to_string()),
                    is_read: Set(if input.is_read.unwrap_or(false) { 1 } else { 0 }),
                    is_bookmarked: Set(if input.is_bookmarked.unwrap_or(false) {
                        1
                    } else {
                        0
                    }),
                    last_page_read: Set(input.last_page_read.unwrap_or(0)),
                    total_pages: Set(input.total_pages.unwrap_or(0)),
                    scanlator: Set(input
                        .scanlator
                        .flatten()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())),
                    updated_at: Set(updated_at),
                };
                (active.insert(&txn).await?, false)
            }
        };

        txn.commit().await?;
        let record: ChapterStateRecord = model.into();
        let transitioned = !prev_is_read && record.is_read;
        Ok((record, transitioned))
    }

    // -----------------------------------------------------------------------
    // External tracker links (M46.3)
    // -----------------------------------------------------------------------

    /// Lists all tracker links for `(user_id, book_uuid)`.
    pub async fn list_tracker_links_for_book(
        &self,
        user_id: i64,
        book_uuid: &str,
    ) -> Result<Vec<TrackerLinkRecord>, AuthDbError> {
        let rows = tracker_links::Entity::find()
            .filter(tracker_links::Column::UserId.eq(user_id))
            .filter(tracker_links::Column::BookUuid.eq(book_uuid))
            .order_by_asc(tracker_links::Column::Id)
            .all(&self.db)
            .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Lists all tracker links owned by `user_id`.
    pub async fn list_all_tracker_links(
        &self,
        user_id: i64,
    ) -> Result<Vec<TrackerLinkRecord>, AuthDbError> {
        let rows = tracker_links::Entity::find()
            .filter(tracker_links::Column::UserId.eq(user_id))
            .order_by_asc(tracker_links::Column::Id)
            .all(&self.db)
            .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Inserts a new tracker link owned by `user_id`.
    pub async fn create_tracker_link(
        &self,
        user_id: i64,
        input: CreateTrackerLinkInput,
    ) -> Result<TrackerLinkRecord, AuthDbError> {
        let updated_at = match input.updated_at.as_deref() {
            Some(ts) => parse_rfc3339_utc(ts)?.to_rfc3339(),
            None => Utc::now().to_rfc3339(),
        };
        let active = tracker_links::ActiveModel {
            id: Default::default(),
            user_id: Set(user_id),
            book_uuid: Set(input.book_uuid),
            series_name: Set(input
                .series_name
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())),
            service: Set(input.service),
            remote_id: Set(input.remote_id),
            remote_title: Set(input.remote_title),
            remote_url: Set(input.remote_url),
            status: Set(input.status),
            last_chapter_read: Set(input.last_chapter_read),
            total_chapters: Set(input.total_chapters),
            score: Set(input.score),
            started_at: Set(input.started_at),
            finished_at: Set(input.finished_at),
            updated_at: Set(updated_at),
        };
        Ok(active.insert(&self.db).await?.into())
    }

    /// Updates a tracker link owned by `user_id` and scoped to `book_uuid`. Returns `None` if missing.
    pub async fn update_tracker_link(
        &self,
        user_id: i64,
        book_uuid: &str,
        tracker_id: i64,
        input: UpdateTrackerLinkInput,
    ) -> Result<Option<TrackerLinkRecord>, AuthDbError> {
        let Some(row) = tracker_links::Entity::find_by_id(tracker_id)
            .filter(tracker_links::Column::UserId.eq(user_id))
            .filter(tracker_links::Column::BookUuid.eq(book_uuid))
            .one(&self.db)
            .await?
        else {
            return Ok(None);
        };

        let mut active: tracker_links::ActiveModel = row.into();
        if let Some(v) = input.remote_title {
            active.remote_title = Set(v);
        }
        if let Some(v) = input.remote_url {
            active.remote_url = Set(v);
        }
        if let Some(v) = input.status {
            active.status = Set(v);
        }
        if let Some(v) = input.last_chapter_read {
            active.last_chapter_read = Set(v);
        }
        if let Some(v) = input.total_chapters {
            active.total_chapters = Set(v);
        }
        if let Some(v) = input.score {
            active.score = Set(v);
        }
        if let Some(v) = input.started_at {
            active.started_at = Set(v);
        }
        if let Some(v) = input.finished_at {
            active.finished_at = Set(v);
        }
        active.updated_at = Set(Utc::now().to_rfc3339());
        Ok(Some(active.update(&self.db).await?.into()))
    }

    /// Deletes a tracker link owned by `user_id` and scoped to `book_uuid`.
    pub async fn delete_tracker_link(
        &self,
        user_id: i64,
        book_uuid: &str,
        tracker_id: i64,
    ) -> Result<bool, AuthDbError> {
        let res = tracker_links::Entity::delete_many()
            .filter(tracker_links::Column::Id.eq(tracker_id))
            .filter(tracker_links::Column::UserId.eq(user_id))
            .filter(tracker_links::Column::BookUuid.eq(book_uuid))
            .exec(&self.db)
            .await?;
        Ok(res.rows_affected > 0)
    }

    /// Monotonically advances `last_chapter_read` for every tracker link owned by `user_id`
    /// matching `book_uuid` or `series_name` when `chapter_number` exceeds the stored value.
    pub async fn advance_trackers_for_chapter_read(
        &self,
        user_id: i64,
        book_uuid: &str,
        series_name: Option<&str>,
        chapter_number: f64,
    ) -> Result<Vec<TrackerLinkRecord>, AuthDbError> {
        if !chapter_number.is_finite() || chapter_number < 0.0 {
            return Ok(Vec::new());
        }

        let trimmed_series = series_name
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut cond = Condition::any().add(tracker_links::Column::BookUuid.eq(book_uuid));
        if let Some(series) = trimmed_series {
            cond = cond.add(tracker_links::Column::SeriesName.eq(series));
        }

        let txn = self.db.begin().await?;
        let matches = tracker_links::Entity::find()
            .filter(tracker_links::Column::UserId.eq(user_id))
            .filter(cond)
            .all(&txn)
            .await?;

        let now = Utc::now().to_rfc3339();
        let mut advanced = Vec::new();
        for row in matches {
            if chapter_number > row.last_chapter_read {
                let mut active: tracker_links::ActiveModel = row.into();
                active.last_chapter_read = Set(chapter_number);
                active.updated_at = Set(now.clone());
                advanced.push(active.update(&txn).await?.into());
            }
        }
        txn.commit().await?;
        Ok(advanced)
    }
}

async fn init_schema(db: &DatabaseConnection) -> Result<(), AuthDbError> {
    use sea_orm::ConnectionTrait;
    db.execute_unprepared(
        "CREATE TABLE IF NOT EXISTS users (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            username TEXT NOT NULL UNIQUE,
            password_hash TEXT NOT NULL,
            role TEXT NOT NULL CHECK(role IN ('admin', 'member')),
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS sessions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            token_hash TEXT NOT NULL UNIQUE,
            expires_at TEXT NOT NULL,
            revoked_at TEXT,
            created_at TEXT NOT NULL,
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_sessions_user_id ON sessions(user_id);
        CREATE TABLE IF NOT EXISTS reading_positions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            book_uuid TEXT NOT NULL,
            edition TEXT NOT NULL,
            recording_sha256 TEXT NOT NULL,
            source_anchor TEXT NOT NULL,
            offset_ms INTEGER NOT NULL,
            updated_at TEXT NOT NULL,
            UNIQUE(user_id, book_uuid, edition),
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_reading_positions_lookup
            ON reading_positions(user_id, book_uuid);
        CREATE TABLE IF NOT EXISTS annotations (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            book_uuid TEXT NOT NULL,
            chapter_index INTEGER NOT NULL DEFAULT 0,
            start_offset INTEGER NOT NULL DEFAULT 0,
            end_offset INTEGER NOT NULL DEFAULT 0,
            color TEXT NOT NULL CHECK(color IN ('yellow', 'green', 'blue', 'pink')),
            kind TEXT NOT NULL CHECK(kind IN ('highlight', 'bookmark', 'note')),
            quote TEXT NOT NULL DEFAULT '',
            note TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_annotations_user_book
            ON annotations(user_id, book_uuid, chapter_index, start_offset);
        CREATE TABLE IF NOT EXISTS server_meta (
            key TEXT PRIMARY KEY NOT NULL,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS user_voice_profiles (
            id TEXT PRIMARY KEY NOT NULL,
            user_id INTEGER NOT NULL,
            name TEXT NOT NULL,
            description TEXT,
            language TEXT NOT NULL DEFAULT 'en',
            supported_engines_json TEXT NOT NULL,
            composite_path TEXT NOT NULL,
            transcript TEXT NOT NULL DEFAULT '',
            total_duration_ms INTEGER NOT NULL DEFAULT 0,
            sha256 TEXT NOT NULL,
            is_default INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_user_voice_profiles_user
            ON user_voice_profiles(user_id);
        CREATE TABLE IF NOT EXISTS user_voice_samples (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            voice_id TEXT NOT NULL,
            label TEXT NOT NULL,
            sample_path TEXT NOT NULL,
            transcript TEXT NOT NULL DEFAULT '',
            duration_ms INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            FOREIGN KEY (voice_id) REFERENCES user_voice_profiles(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_user_voice_samples_voice
            ON user_voice_samples(voice_id);
        CREATE TABLE IF NOT EXISTS media_server_connections (
            id TEXT PRIMARY KEY NOT NULL,
            user_id INTEGER NOT NULL,
            name TEXT NOT NULL,
            kind TEXT NOT NULL,
            base_url TEXT NOT NULL,
            api_token TEXT NOT NULL DEFAULT '',
            remote_user_id TEXT,
            sync_direction TEXT NOT NULL DEFAULT 'two_way',
            enabled INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_media_server_connections_user
            ON media_server_connections(user_id);
        CREATE TABLE IF NOT EXISTS library_categories (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            name TEXT NOT NULL,
            sort_order INTEGER NOT NULL DEFAULT 0,
            flags INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            UNIQUE(user_id, name),
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_library_categories_user
            ON library_categories(user_id, sort_order, id);
        CREATE TABLE IF NOT EXISTS book_categories (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            book_uuid TEXT NOT NULL,
            category_id INTEGER NOT NULL,
            created_at TEXT NOT NULL,
            UNIQUE(user_id, book_uuid, category_id),
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
            FOREIGN KEY (category_id) REFERENCES library_categories(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_book_categories_lookup
            ON book_categories(user_id, book_uuid);
        CREATE INDEX IF NOT EXISTS idx_book_categories_cat
            ON book_categories(category_id);
        CREATE TABLE IF NOT EXISTS chapter_states (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            book_uuid TEXT NOT NULL,
            is_read INTEGER NOT NULL DEFAULT 0,
            is_bookmarked INTEGER NOT NULL DEFAULT 0,
            last_page_read INTEGER NOT NULL DEFAULT 0,
            total_pages INTEGER NOT NULL DEFAULT 0,
            scanlator TEXT,
            updated_at TEXT NOT NULL,
            UNIQUE(user_id, book_uuid),
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_chapter_states_user
            ON chapter_states(user_id);
        CREATE TABLE IF NOT EXISTS tracker_links (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            book_uuid TEXT NOT NULL,
            series_name TEXT,
            service TEXT NOT NULL,
            remote_id TEXT NOT NULL,
            remote_title TEXT,
            remote_url TEXT,
            status TEXT NOT NULL DEFAULT 'reading',
            last_chapter_read REAL NOT NULL DEFAULT 0.0,
            total_chapters INTEGER,
            score REAL,
            started_at TEXT,
            finished_at TEXT,
            updated_at TEXT NOT NULL,
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_tracker_links_user_book
            ON tracker_links(user_id, book_uuid);
        CREATE INDEX IF NOT EXISTS idx_tracker_links_user_series
            ON tracker_links(user_id, series_name);",
    )
    .await?;
    Ok(())
}

async fn load_or_create_jwt_secret(db: &DatabaseConnection) -> Result<Vec<u8>, AuthDbError> {
    if let Some(entry) = server_meta::Entity::find_by_id(JWT_SECRET_META_KEY.to_string())
        .one(db)
        .await?
    {
        return hex::decode(&entry.value)
            .map_err(|e| AuthDbError::InvalidSecret(format!("corrupt jwt_secret_hex: {e}")));
    }
    let mut secret = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut secret);
    let encoded = hex::encode(secret);
    let active = server_meta::ActiveModel {
        key: Set(JWT_SECRET_META_KEY.to_string()),
        value: Set(encoded),
    };
    active.insert(db).await?;
    Ok(secret.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn mihon_categories_chapters_and_trackers_crud_scoped_per_user() {
        let tmp = TempDir::new().expect("tempdir");
        let db = AuthDb::open(&tmp.path().join("auth.db")).await.expect("open");
        let alice = db.create_user("alice", "pw1", "admin").await.expect("alice");
        let bob = db.create_user("bob", "pw2", "member").await.expect("bob");

        // Categories CRUD + per-user uniqueness
        let c1 = db.create_category(alice.id, "Manga", 1, 0).await.expect("cat1");
        let c2 = db.create_category(alice.id, "Webtoons", 2, 0).await.expect("cat2");
        assert!(db.create_category(alice.id, "Manga", 3, 0).await.is_err());
        let bob_cat = db.create_category(bob.id, "Manga", 0, 0).await.expect("bob cat");
        assert_ne!(c1.id, bob_cat.id);

        let updated = db
            .update_category(alice.id, c1.id, Some("Shonen".to_string()), Some(5), Some(1))
            .await
            .expect("update")
            .expect("exists");
        assert_eq!(updated.name, "Shonen");
        assert_eq!(updated.sort_order, 5);
        assert_eq!(updated.flags, 1);

        // Bob cannot modify Alice's category or assign it to a book
        assert!(db.update_category(bob.id, c1.id, Some("Hacked".to_string()), None, None).await.expect("ok").is_none());
        assert!(db.set_book_categories(bob.id, "uuid-1", &[c1.id]).await.is_err());

        // Assign & cascade delete
        let assigned = db
            .set_book_categories(alice.id, "uuid-1", &[c1.id, c2.id, c1.id])
            .await
            .expect("assign");
        assert_eq!(assigned.len(), 2);
        assert!(db.delete_category(alice.id, c2.id).await.expect("del"));
        let remaining = db.list_book_categories(alice.id, "uuid-1").await.expect("list");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, c1.id);

        // Chapter state transitions & partial updates
        let (st1, t1) = db
            .upsert_chapter_state(
                alice.id,
                "uuid-1",
                UpsertChapterStateInput {
                    last_page_read: Some(7),
                    total_pages: Some(20),
                    scanlator: Some(Some("ScanTeam".to_string())),
                    ..Default::default()
                },
            )
            .await
            .expect("upsert1");
        assert!(!t1);
        assert!(!st1.is_read);
        assert_eq!(st1.last_page_read, 7);

        let (st2, t2) = db
            .upsert_chapter_state(
                alice.id,
                "uuid-1",
                UpsertChapterStateInput {
                    is_read: Some(true),
                    is_bookmarked: Some(true),
                    ..Default::default()
                },
            )
            .await
            .expect("upsert2");
        assert!(t2);
        assert!(st2.is_read);
        assert!(st2.is_bookmarked);
        assert_eq!(st2.last_page_read, 7);
        assert_eq!(st2.scanlator.as_deref(), Some("ScanTeam"));

        // Second mark-read does not re-trigger transition
        let (_, t3) = db
            .upsert_chapter_state(
                alice.id,
                "uuid-1",
                UpsertChapterStateInput {
                    is_read: Some(true),
                    ..Default::default()
                },
            )
            .await
            .expect("upsert3");
        assert!(!t3);

        // Trackers CRUD & monotonic auto-advance
        let tr = db
            .create_tracker_link(
                alice.id,
                CreateTrackerLinkInput {
                    book_uuid: "uuid-1".to_string(),
                    series_name: Some("Berserk".to_string()),
                    service: "anilist".to_string(),
                    remote_id: "30002".to_string(),
                    remote_title: Some("Berserk".to_string()),
                    remote_url: Some("https://anilist.co/manga/30002".to_string()),
                    status: "reading".to_string(),
                    last_chapter_read: 2.0,
                    total_chapters: None,
                    score: Some(9.5),
                    started_at: None,
                    finished_at: None,
                    updated_at: None,
                },
            )
            .await
            .expect("create tracker");

        let adv = db
            .advance_trackers_for_chapter_read(alice.id, "uuid-2", Some("Berserk"), 5.0)
            .await
            .expect("advance");
        assert_eq!(adv.len(), 1);
        assert!((adv[0].last_chapter_read - 5.0).abs() < 1e-6);

        // Lower chapter number must NOT regress tracker
        let no_adv = db
            .advance_trackers_for_chapter_read(alice.id, "uuid-2", Some("Berserk"), 3.0)
            .await
            .expect("no regress");
        assert!(no_adv.is_empty());

        // Bob cannot delete or update Alice's tracker
        assert!(!db.delete_tracker_link(bob.id, "uuid-1", tr.id).await.expect("bob del"));
        assert!(db.delete_tracker_link(alice.id, "uuid-1", tr.id).await.expect("alice del"));
    }
}
