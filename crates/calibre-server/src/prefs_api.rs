//! Calibre 9.17 configurability API: Preferences bundle CRUD/reset with secret masking,
//! Custom Columns lifecycle, Plugboard live preview, and Template evaluation with stored functions.
//!
//! When `state.auth_required` is `true`, mutating endpoints enforce the `admin` role.

use std::collections::BTreeMap;

use axum::Extension;
use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use calibre_db::{
    BookRecord, CalibrePreferencesBundle, CustomColumn, PlugboardRule, apply_plugboards,
    count_matching_plugboards, delete_custom_column, eval_template_with_stored,
    load_preferences_bundle, mask_email_secrets, merge_preferences_patch, reset_preferences_bundle,
    save_preferences_bundle,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::auth::AuthenticatedUser;
use crate::{ApiError, AppState};

#[derive(Debug, Serialize)]
pub struct CustomColumnsListResponse {
    pub columns: Vec<CustomColumn>,
}

#[derive(Debug, Deserialize)]
pub struct CreateCustomColumnRequest {
    pub label: String,
    pub name: String,
    pub datatype: String,
    #[serde(default)]
    pub is_multiple: bool,
    #[serde(default)]
    pub display: Option<Value>,
}

#[derive(Debug, Serialize)]
pub struct DeleteCustomColumnResponse {
    pub deleted: bool,
    pub label: String,
}

#[derive(Debug, Deserialize)]
pub struct PlugboardPreviewRequest {
    pub book_id: i64,
    pub format: String,
    pub device: String,
    #[serde(default)]
    pub rules: Option<Vec<PlugboardRule>>,
}

#[derive(Debug, Serialize)]
pub struct PlugboardPreviewResponse {
    pub book_id: i64,
    pub format: String,
    pub device: String,
    pub applied_rules: usize,
    pub original: BookRecord,
    pub transformed: BookRecord,
}

#[derive(Debug, Deserialize)]
pub struct TemplateEvaluateRequest {
    pub book_id: i64,
    pub template: String,
    #[serde(default)]
    pub stored_templates: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Serialize)]
pub struct TemplateEvaluateResponse {
    pub book_id: i64,
    pub template: String,
    pub result: String,
}

fn require_admin_if_auth_enabled(
    state: &AppState,
    user: Option<&Extension<AuthenticatedUser>>,
) -> Result<(), ApiError> {
    if !state.auth_required {
        return Ok(());
    }
    let Some(Extension(principal)) = user else {
        return Err(ApiError::unauthorized("authentication required"));
    };
    if principal.user.role != "admin" {
        return Err(ApiError::forbidden("admin role required"));
    }
    Ok(())
}

/// `GET /api/preferences` — returns the typed preferences bundle with SMTP secrets masked.
pub async fn api_get_preferences(
    State(state): State<AppState>,
) -> Result<Json<CalibrePreferencesBundle>, ApiError> {
    let library = state.current_library().await;
    let bundle = load_preferences_bundle(&library).await?;
    Ok(Json(mask_email_secrets(&bundle)))
}

/// `PUT /api/preferences` — merges a full or partial JSON patch, persists, and returns the masked bundle.
pub async fn api_put_preferences(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(patch): Json<Value>,
) -> Result<Json<CalibrePreferencesBundle>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let library = state.current_library().await;
    let current = load_preferences_bundle(&library).await?;
    let merged = merge_preferences_patch(&current, &patch)?;
    save_preferences_bundle(&library, &merged).await?;
    Ok(Json(mask_email_secrets(&merged)))
}

/// `POST /api/preferences/reset` — resets the preferences bundle to defaults and returns it.
pub async fn api_reset_preferences(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
) -> Result<Json<CalibrePreferencesBundle>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let library = state.current_library().await;
    let reset = reset_preferences_bundle(&library).await?;
    Ok(Json(mask_email_secrets(&reset)))
}

/// `GET /api/custom-columns` — lists all custom columns in the active library.
pub async fn api_list_custom_columns(
    State(state): State<AppState>,
) -> Result<Json<CustomColumnsListResponse>, ApiError> {
    let library = state.current_library().await;
    let columns = library.list_custom_columns().await?;
    Ok(Json(CustomColumnsListResponse { columns }))
}

/// `POST /api/custom-columns` — creates a new Calibre-compatible custom column.
pub async fn api_create_custom_column(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(payload): Json<CreateCustomColumnRequest>,
) -> Result<(StatusCode, Json<CustomColumn>), ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let library = state.current_library().await;
    let created = library
        .create_custom_column(
            &payload.label,
            &payload.name,
            &payload.datatype,
            payload.is_multiple,
            payload.display,
        )
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// `DELETE /api/custom-columns/{label}` — removes a custom column and drops its backing tables.
pub async fn api_delete_custom_column(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    AxumPath(label): AxumPath<String>,
) -> Result<Json<DeleteCustomColumnResponse>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let decoded = percent_encoding::percent_decode_str(&label)
        .decode_utf8_lossy()
        .into_owned();
    let clean = decoded.trim().trim_start_matches('#').to_string();
    let library = state.current_library().await;
    let deleted = delete_custom_column(&library, &clean).await?;
    if !deleted {
        return Err(ApiError::not_found(format!(
            "custom column '#{clean}' not found"
        )));
    }
    Ok(Json(DeleteCustomColumnResponse {
        deleted: true,
        label: clean,
    }))
}

/// `POST /api/plugboards/preview` — evaluates plugboard rules live against a book.
pub async fn api_plugboards_preview(
    State(state): State<AppState>,
    Json(payload): Json<PlugboardPreviewRequest>,
) -> Result<Json<PlugboardPreviewResponse>, ApiError> {
    let library = state.current_library().await;
    let original = library.get_book(payload.book_id).await?;
    let rules = match payload.rules {
        Some(r) => r,
        None => load_preferences_bundle(&library).await?.plugboards,
    };
    let applied_rules = count_matching_plugboards(&payload.format, &payload.device, &rules);
    let transformed = apply_plugboards(&original, &payload.format, &payload.device, &rules);
    Ok(Json(PlugboardPreviewResponse {
        book_id: payload.book_id,
        format: payload.format,
        device: payload.device,
        applied_rules,
        original,
        transformed,
    }))
}

/// `POST /api/templates/evaluate` — evaluates a template (plus stored functions) against a book.
pub async fn api_templates_evaluate(
    State(state): State<AppState>,
    Json(payload): Json<TemplateEvaluateRequest>,
) -> Result<Json<TemplateEvaluateResponse>, ApiError> {
    let library = state.current_library().await;
    let book = library.get_book(payload.book_id).await?;
    let mut stored = load_preferences_bundle(&library).await?.stored_templates;
    if let Some(overrides) = payload.stored_templates {
        stored.extend(overrides);
    }
    let result = eval_template_with_stored(&payload.template, &book, &stored);
    Ok(Json(TemplateEvaluateResponse {
        book_id: payload.book_id,
        template: payload.template,
        result,
    }))
}
