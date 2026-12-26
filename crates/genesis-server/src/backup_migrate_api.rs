//! Python Calibre switchover and single-file SQLite full-library backup (`.genesis-backup.db`;
//! also accepts legacy `.calibre-backup.db` on inspect/verify/restore) API.
//!
//! All endpoints are guarded by `auth_middleware` when authentication is enabled.
//! Source Python Calibre libraries are inspected strictly read-only via disposable
//! snapshot copies inside `genesis-devices`.

use std::fs;
use std::path::PathBuf;

use axum::Extension;
use axum::Json;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use genesis_devices::{
    DeviceError, DiscoveredCalibreLibrary, FullBackupOptions, FullBackupReport, FullBackupSummary,
    FullBackupVerification, FullRestoreReport, MigrationOptions, MigrationPlan, SwitchMode,
    SwitchReport, create_full_db_backup, discover_python_calibre_libraries, inspect_full_db_backup,
    plan_migration, restore_full_db_backup, switch_from_python_calibre, verify_full_db_backup,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::AuthenticatedUser;
use crate::{ApiError, AppState, require_admin_if_auth_enabled, validate_safe_fs_path};

#[derive(Debug, Default, Deserialize)]
pub struct DiscoverQuery {
    #[serde(default)]
    pub home: Option<PathBuf>,
    #[serde(default)]
    pub config: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
pub struct DiscoverLibrariesResponse {
    pub libraries: Vec<DiscoveredCalibreLibrary>,
}

#[derive(Debug, Deserialize)]
pub struct MigratePlanRequest {
    pub source: PathBuf,
    pub target: PathBuf,
}

#[derive(Debug, Deserialize)]
pub struct MigrateExecuteRequest {
    pub source: PathBuf,
    pub target: PathBuf,
    pub mode: SwitchMode,
    #[serde(default)]
    pub backup_dir: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
pub struct BackupCreateRequest {
    #[serde(default)]
    pub out_path: Option<PathBuf>,
    #[serde(default)]
    pub include_state: Option<bool>,
    #[serde(default)]
    pub include_voices: Option<bool>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BackupPathRequest {
    pub backup_path: PathBuf,
}

#[derive(Debug, Deserialize)]
pub struct BackupRestoreRequest {
    pub backup_path: PathBuf,
    pub target_library_dir: PathBuf,
    #[serde(default)]
    pub target_state_dir: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
}

fn map_device_err(err: DeviceError) -> ApiError {
    match err {
        DeviceError::SourceNotFound(p) => ApiError::not_found(format!("not found: {}", p.display())),
        DeviceError::UnsafePath(msg) => ApiError::bad_request(format!("unsafe path: {msg}")),
        DeviceError::SymlinkRejected(p) => {
            ApiError::bad_request(format!("symlink rejected: {}", p.display()))
        }
        DeviceError::Migration(msg) => ApiError::bad_request(msg),
        DeviceError::ChecksumMismatch {
            path,
            expected,
            actual,
        } => ApiError::conflict(format!(
            "checksum mismatch for {}: expected {expected}, actual {actual}",
            path.display()
        )),
        other => ApiError::internal(other.to_string()),
    }
}

fn map_client_device_err(err: DeviceError) -> ApiError {
    match err {
        DeviceError::Io(ref io_err)
            if matches!(
                io_err.kind(),
                std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::PermissionDenied
                    | std::io::ErrorKind::InvalidInput
                    | std::io::ErrorKind::NotADirectory
                    | std::io::ErrorKind::IsADirectory
            ) =>
        {
            ApiError::bad_request(format!("invalid or inaccessible path: {io_err}"))
        }
        other => map_device_err(other),
    }
}

fn default_backup_out_path(state: &AppState) -> Result<PathBuf, ApiError> {
    let base_dir = state
        .state_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from(".genesis-server-state"));
    let backups_dir = base_dir.join("backups");
    fs::create_dir_all(&backups_dir)
        .map_err(|e| ApiError::internal(format!("failed to create backups dir: {e}")))?;
    let ts = Utc::now().format("%Y%m%dT%H%M%SZ");
    let suffix = &Uuid::new_v4().simple().to_string()[..8];
    Ok(backups_dir.join(format!("genesis-backup-{ts}-{suffix}.genesis-backup.db")))
}

struct TempBackupFileCleanup(PathBuf);

impl Drop for TempBackupFileCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// `GET /api/migrate/discover` — read-only discovery of existing Python Calibre libraries.
pub async fn api_migrate_discover(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Query(query): Query<DiscoverQuery>,
) -> Result<Json<DiscoverLibrariesResponse>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let libraries =
        discover_python_calibre_libraries(query.home.as_deref(), query.config.as_deref()).await;
    Ok(Json(DiscoverLibrariesResponse { libraries }))
}

/// `POST /api/migrate/plan` — builds a zero-mutation migration dry-run plan.
pub async fn api_migrate_plan(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(req): Json<MigratePlanRequest>,
) -> Result<Json<MigrationPlan>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    validate_safe_fs_path(&req.source, "source")?;
    validate_safe_fs_path(&req.target, "target")?;
    let plan = plan_migration(&MigrationOptions {
        source: req.source,
        target: req.target,
        apply: false,
        readalong_dir: None,
        rollback_dir: None,
    })
    .await
    .map_err(map_client_device_err)?;
    Ok(Json(plan))
}

/// `POST /api/migrate/execute` — switches from Python Calibre (`safe_copy_migrate` or `in_place_with_backup`).
pub async fn api_migrate_execute(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(req): Json<MigrateExecuteRequest>,
) -> Result<Json<SwitchReport>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    validate_safe_fs_path(&req.source, "source")?;
    validate_safe_fs_path(&req.target, "target")?;
    if let Some(ref backup_dir) = req.backup_dir {
        validate_safe_fs_path(backup_dir, "backup_dir")?;
    }
    let report = switch_from_python_calibre(
        &req.source,
        &req.target,
        req.mode,
        req.backup_dir.as_deref(),
    )
    .await
    .map_err(map_client_device_err)?;
    Ok(Json(report))
}

/// `POST /api/library/backup/create` — creates a verified single-file `.genesis-backup.db` archive.
pub async fn api_backup_create(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(req): Json<BackupCreateRequest>,
) -> Result<Json<FullBackupReport>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let (out_path, has_client_out_path) = match req.out_path {
        Some(p) => {
            validate_safe_fs_path(&p, "out_path")?;
            let raw = p.as_os_str().as_encoded_bytes();
            if raw.ends_with(b"/") || raw.ends_with(b"\\") {
                return Err(ApiError::bad_request(
                    "out_path must name a file, not a directory",
                ));
            }
            match fs::symlink_metadata(&p) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(ApiError::bad_request("out_path must not be a symlink"));
                    }
                    if !meta.file_type().is_file() {
                        return Err(ApiError::bad_request(
                            "out_path must point to a regular file path",
                        ));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(ApiError::bad_request(format!(
                        "invalid or inaccessible out_path: {e}"
                    )));
                }
            }
            if let Some(parent) = p.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|e| {
                    ApiError::bad_request(format!("failed to create backup parent directory: {e}"))
                })?;
            }
            (p, true)
        }
        None => (default_backup_out_path(&state)?, false),
    };

    let include_state = req.include_state.unwrap_or(true);
    let include_voices = req.include_voices.unwrap_or(true);

    let library = state.current_library().await;
    let report = create_full_db_backup(
        library.root(),
        &out_path,
        &FullBackupOptions {
            include_state_dir: if include_state {
                state.state_dir.clone()
            } else {
                None
            },
            include_user_voices: include_voices,
            exclude_secrets: true,
            compress_blobs: true,
            notes: req.notes,
        },
    )
    .await
    .map_err(|err| {
        if has_client_out_path {
            map_client_device_err(err)
        } else {
            map_device_err(err)
        }
    })?;

    Ok(Json(report))
}

/// `GET /api/library/backup/download` — generates a fresh temp `.genesis-backup.db`
/// (including state & voices, secrets excluded) and streams it as a download.
pub async fn api_backup_download(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
) -> Result<Response, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let tmp_path = std::env::temp_dir().join(format!(
        "genesis-backup-dl-{}.genesis-backup.db",
        Uuid::new_v4()
    ));
    let _cleanup = TempBackupFileCleanup(tmp_path.clone());

    let library = state.current_library().await;
    create_full_db_backup(
        library.root(),
        &tmp_path,
        &FullBackupOptions {
            include_state_dir: state.state_dir.clone(),
            include_user_voices: true,
            exclude_secrets: true,
            compress_blobs: true,
            notes: Some("Genesis downloadable full backup".to_string()),
        },
    )
    .await
    .map_err(map_device_err)?;

    let bytes = tokio::fs::read(&tmp_path)
        .await
        .map_err(|e| ApiError::internal(format!("failed to read backup archive: {e}")))?;

    let content_len = bytes.len();
    let resp = Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/vnd.sqlite3"),
        )
        .header(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static(
                "attachment; filename=\"genesis-library-full-backup.genesis-backup.db\"",
            ),
        )
        .header(header::CONTENT_LENGTH, content_len.to_string())
        .body(Body::from(bytes))
        .map_err(|e| ApiError::internal(e.to_string()))?;

    Ok(resp)
}

/// `POST /api/library/backup/inspect` — reads manifest summary from a `.genesis-backup.db` (or legacy `.calibre-backup.db`).
pub async fn api_backup_inspect(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(req): Json<BackupPathRequest>,
) -> Result<Json<FullBackupSummary>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    validate_safe_fs_path(&req.backup_path, "backup_path")?;
    let summary = inspect_full_db_backup(&req.backup_path)
        .await
        .map_err(map_client_device_err)?;
    Ok(Json(summary))
}

/// `POST /api/library/backup/verify` — runs integrity, blob SHA-256, and manifest verification.
pub async fn api_backup_verify(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(req): Json<BackupPathRequest>,
) -> Result<Json<FullBackupVerification>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    validate_safe_fs_path(&req.backup_path, "backup_path")?;
    let report = verify_full_db_backup(&req.backup_path)
        .await
        .map_err(map_client_device_err)?;
    Ok(Json(report))
}

/// `POST /api/library/backup/restore` — verifies and restores a `.genesis-backup.db` (or legacy `.calibre-backup.db`) into fresh dirs.
pub async fn api_backup_restore(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(req): Json<BackupRestoreRequest>,
) -> Result<Json<FullRestoreReport>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    validate_safe_fs_path(&req.backup_path, "backup_path")?;
    validate_safe_fs_path(&req.target_library_dir, "target_library_dir")?;
    if let Some(ref target_state_dir) = req.target_state_dir {
        validate_safe_fs_path(target_state_dir, "target_state_dir")?;
    }
    let report = restore_full_db_backup(
        &req.backup_path,
        &req.target_library_dir,
        req.target_state_dir.as_deref(),
        req.overwrite,
    )
    .await
    .map_err(map_client_device_err)?;
    Ok(Json(report))
}
