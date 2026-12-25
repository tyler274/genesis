//! Home media server connections, masked token storage, live probe/sync, and NFO export API.

use std::path::PathBuf;
use std::str::FromStr;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use calibre_devices::{
    MediaServerConfig, MediaServerKind, MediaSyncEngine, MediaSyncReport, RemoteMediaItem,
    ServerProbeResult, SyncDirection, build_connector, export_for_media_server,
};
use calibre_reader::AnchorStore;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::AuthenticatedUser;
use crate::auth_db::{AuthDb, CreateMediaServerInput, MediaServerConnectionRecord};
use crate::{
    ApiError, AppState, require_admin_user_if_auth_enabled, validate_http_url_no_metadata,
    validate_safe_fs_path,
};

/// Public projection of a media server connection (NEVER exposes raw `api_token`).
#[derive(Debug, Clone, Serialize)]
pub struct MediaServerDto {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub has_token: bool,
    pub api_token_preview: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    pub sync_direction: SyncDirection,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize)]
pub struct MediaServersListResponse {
    pub servers: Vec<MediaServerDto>,
}

#[derive(Debug, Serialize)]
pub struct MediaServerSingleResponse {
    pub server: MediaServerDto,
}

#[derive(Debug, Serialize)]
pub struct DeleteMediaServerResponse {
    pub deleted: bool,
    pub id: String,
}

#[derive(Debug, Serialize)]
pub struct MediaServerItemsResponse {
    pub server_id: String,
    pub items: Vec<RemoteMediaItem>,
}

#[derive(Debug, Serialize)]
pub struct ExportNfoResponse {
    pub exported_books: usize,
    pub files_exported: usize,
    pub nfo_written: usize,
    pub abs_metadata_written: usize,
    pub out_dir: String,
}

#[derive(Debug, Deserialize)]
pub struct SaveMediaServerRequest {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    #[serde(default)]
    pub api_token: String,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub sync_direction: SyncDirection,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct SyncMediaServerRequest {
    #[serde(default)]
    pub direction: Option<SyncDirection>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ExportNfoRequest {
    #[serde(default)]
    pub out_dir: Option<String>,
}

fn default_true() -> bool {
    true
}

fn mask_token(token: &str) -> (bool, String) {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return (false, String::new());
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 4 {
        (true, "••••".to_string())
    } else {
        let suffix: String = chars[chars.len() - 4..].iter().collect();
        (true, format!("••••{suffix}"))
    }
}

fn parse_sync_direction(raw: &str) -> SyncDirection {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pull_only" => SyncDirection::PullOnly,
        "push_only" => SyncDirection::PushOnly,
        _ => SyncDirection::TwoWay,
    }
}

fn sync_direction_str(dir: SyncDirection) -> &'static str {
    match dir {
        SyncDirection::TwoWay => "two_way",
        SyncDirection::PullOnly => "pull_only",
        SyncDirection::PushOnly => "push_only",
    }
}

fn to_dto(rec: MediaServerConnectionRecord) -> MediaServerDto {
    let (has_token, api_token_preview) = mask_token(&rec.api_token);
    MediaServerDto {
        id: rec.id,
        name: rec.name,
        kind: rec.kind,
        base_url: rec.base_url,
        has_token,
        api_token_preview,
        user_id: rec.remote_user_id,
        sync_direction: parse_sync_direction(&rec.sync_direction),
        enabled: rec.enabled,
        created_at: rec.created_at,
        updated_at: rec.updated_at,
    }
}

fn to_config(rec: &MediaServerConnectionRecord) -> Result<MediaServerConfig, ApiError> {
    validate_http_url_no_metadata(&rec.base_url, "base_url")?;
    let kind = MediaServerKind::from_str(&rec.kind)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(MediaServerConfig {
        id: rec.id.clone(),
        name: rec.name.clone(),
        kind,
        base_url: rec.base_url.clone(),
        api_token: rec.api_token.clone(),
        user_id: rec.remote_user_id.clone(),
        sync_direction: parse_sync_direction(&rec.sync_direction),
        enabled: rec.enabled,
    })
}

fn require_auth_db(state: &AppState) -> Result<&AuthDb, ApiError> {
    state
        .auth_db
        .as_deref()
        .ok_or_else(|| ApiError::internal("authentication store is not configured"))
}

fn require_user(ext: &axum::http::Extensions) -> Result<AuthenticatedUser, ApiError> {
    ext.get::<AuthenticatedUser>()
        .cloned()
        .ok_or_else(|| ApiError::unauthorized("authentication required"))
}

/// `GET /api/media-servers` — lists configured connections with masked tokens.
pub async fn api_list_media_servers(
    State(state): State<AppState>,
    req: axum::extract::Request,
) -> Result<Json<MediaServersListResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let rows = auth_db
        .list_media_servers(principal.user.id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(Json(MediaServersListResponse {
        servers: rows.into_iter().map(to_dto).collect(),
    }))
}

/// `POST /api/media-servers` — saves a new home media server connection.
pub async fn api_create_media_server(
    State(state): State<AppState>,
    req: axum::extract::Request,
) -> Result<(StatusCode, Json<MediaServerSingleResponse>), ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    require_admin_user_if_auth_enabled(&state, Some(&principal))?;

    let bytes = axum::body::to_bytes(req.into_body(), 1024 * 64)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read body: {e}")))?;
    let payload: SaveMediaServerRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?;

    let name = payload.name.trim().to_string();
    let base_url = payload.base_url.trim().trim_end_matches('/').to_string();
    if name.is_empty() || base_url.is_empty() {
        return Err(ApiError::bad_request("name and base_url are required"));
    }
    validate_http_url_no_metadata(&base_url, "base_url")?;
    let kind = MediaServerKind::from_str(&payload.kind)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;

    let id = format!("ms-{}", Uuid::new_v4().simple());
    let rec = auth_db
        .create_media_server(
            principal.user.id,
            CreateMediaServerInput {
                id,
                name,
                kind: kind.as_str().to_string(),
                base_url,
                api_token: payload.api_token.trim().to_string(),
                remote_user_id: payload.user_id.filter(|s| !s.trim().is_empty()),
                sync_direction: sync_direction_str(payload.sync_direction).to_string(),
                enabled: payload.enabled,
            },
        )
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;

    Ok((
        StatusCode::CREATED,
        Json(MediaServerSingleResponse {
            server: to_dto(rec),
        }),
    ))
}

/// `DELETE /api/media-servers/{id}` — removes a media server connection.
pub async fn api_delete_media_server(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    req: axum::extract::Request,
) -> Result<Json<DeleteMediaServerResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    require_admin_user_if_auth_enabled(&state, Some(&principal))?;
    let deleted = auth_db
        .delete_media_server(principal.user.id, &id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    if !deleted {
        return Err(ApiError::not_found(format!("media server '{id}' not found")));
    }
    Ok(Json(DeleteMediaServerResponse { deleted: true, id }))
}

/// `POST /api/media-servers/{id}/test` — probes connectivity and library count.
pub async fn api_test_media_server(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    req: axum::extract::Request,
) -> Result<Json<ServerProbeResult>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    require_admin_user_if_auth_enabled(&state, Some(&principal))?;
    let rec = auth_db
        .get_media_server(principal.user.id, &id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .ok_or_else(|| ApiError::not_found(format!("media server '{id}' not found")))?;
    let cfg = to_config(&rec)?;
    let connector = build_connector(&cfg);
    let result = connector
        .probe()
        .await
        .map_err(|e| ApiError {
            status: StatusCode::BAD_GATEWAY,
            message: format!("media server probe failed: {e}"),
        })?;
    Ok(Json(result))
}

/// `GET /api/media-servers/{id}/items` — lists items across all remote libraries.
pub async fn api_list_media_server_items(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    req: axum::extract::Request,
) -> Result<Json<MediaServerItemsResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let rec = auth_db
        .get_media_server(principal.user.id, &id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .ok_or_else(|| ApiError::not_found(format!("media server '{id}' not found")))?;
    let cfg = to_config(&rec)?;
    let connector = build_connector(&cfg);
    let libraries = connector.list_libraries().await.map_err(|e| ApiError {
        status: StatusCode::BAD_GATEWAY,
        message: format!("failed to list remote libraries: {e}"),
    })?;
    let mut items = Vec::new();
    for lib in libraries {
        let mut lib_items = connector.list_items(&lib.id).await.map_err(|e| ApiError {
            status: StatusCode::BAD_GATEWAY,
            message: format!("failed to list items for library '{}': {e}", lib.name),
        })?;
        items.append(&mut lib_items);
    }
    Ok(Json(MediaServerItemsResponse {
        server_id: id,
        items,
    }))
}

/// `POST /api/media-servers/{id}/sync` — runs bidirectional monotonic sync.
pub async fn api_sync_media_server(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    req: axum::extract::Request,
) -> Result<Json<MediaSyncReport>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    require_admin_user_if_auth_enabled(&state, Some(&principal))?;
    let rec = auth_db
        .get_media_server(principal.user.id, &id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .ok_or_else(|| ApiError::not_found(format!("media server '{id}' not found")))?;

    let bytes = axum::body::to_bytes(req.into_body(), 1024 * 16)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read body: {e}")))?;
    let payload: SyncMediaServerRequest = if bytes.is_empty() {
        SyncMediaServerRequest::default()
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?
    };

    let cfg = to_config(&rec)?;
    let direction = payload.direction.unwrap_or(cfg.sync_direction);
    let connector = build_connector(&cfg);
    let engine = MediaSyncEngine::new(direction);

    let anchors_path = state
        .state_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from(".calibre-server-state"))
        .join("anchors")
        .join(format!("user_{}.json", principal.user.id));
    let mut store = AnchorStore::open(&anchors_path)
        .map_err(|e| ApiError::internal(format!("failed to open anchor store: {e}")))?;

    let library = state.current_library().await;
    let report = engine
        .sync_all_libraries(
            connector.as_ref(),
            &library,
            &mut store,
            Utc::now().timestamp_millis(),
        )
        .await
        .map_err(|e| ApiError {
            status: StatusCode::BAD_GATEWAY,
            message: format!("media server sync failed: {e}"),
        })?;
    Ok(Json(report))
}

/// `POST /api/media-servers/{id}/export-nfo` — exports Kodi/Jellyfin/Emby/ABS metadata & NFOs.
pub async fn api_export_media_server_nfo(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    req: axum::extract::Request,
) -> Result<Json<ExportNfoResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    require_admin_user_if_auth_enabled(&state, Some(&principal))?;
    let rec = auth_db
        .get_media_server(principal.user.id, &id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .ok_or_else(|| ApiError::not_found(format!("media server '{id}' not found")))?;
    let kind = MediaServerKind::from_str(&rec.kind)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;

    let bytes = axum::body::to_bytes(req.into_body(), 1024 * 16)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read body: {e}")))?;
    let payload: ExportNfoRequest = if bytes.is_empty() {
        ExportNfoRequest::default()
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?
    };

    let out_dir = match payload
        .out_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(custom) => {
            let p = PathBuf::from(custom);
            validate_safe_fs_path(&p, "out_dir")?;
            p
        }
        None => state
            .state_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from(".calibre-server-state"))
            .join("media_exports")
            .join(&id),
    };

    let library = state.current_library().await;
    let report = export_for_media_server(&library, &out_dir, kind)
        .await
        .map_err(|e| ApiError::internal(format!("NFO export failed: {e}")))?;

    Ok(Json(ExportNfoResponse {
        exported_books: report.books_exported,
        files_exported: report.files_exported,
        nfo_written: report.nfo_written,
        abs_metadata_written: report.abs_metadata_written,
        out_dir: report.output_dir.display().to_string(),
    }))
}
