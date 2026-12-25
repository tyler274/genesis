//! External manga/comic tracker links API (AniList, MAL, Kitsu, MangaUpdates, Shikimori, Komga, Kavita).
//!
//! All mutating and reading endpoints are strictly scoped to the authenticated user's `user_id`.
//! Tracker metadata is validated tightly to prevent SSRF and XSS (`javascript:`, `http://`,
//! `file://`, `data:`, credentials, and private/loopback/link-local IPs are rejected).
//!
//! ## Routes exposed by [`trackers_router`]
//! - `GET    /api/trackers/services`                  → [`api_list_tracker_services`]
//! - `GET    /api/books/{id}/trackers`                → [`api_list_book_trackers`]
//! - `POST   /api/books/{id}/trackers`                → [`api_create_book_tracker`]
//! - `PATCH  /api/books/{id}/trackers/{tracker_id}`   → [`api_update_book_tracker`]
//! - `DELETE /api/books/{id}/trackers/{tracker_id}`   → [`api_delete_book_tracker`]

use std::net::{IpAddr, Ipv4Addr};

use axum::extract::{Path as AxumPath, Request, State};
use axum::http::StatusCode;
use axum::routing::{get, patch};
use axum::{Json, Router};
use calibre_db::BookRecord;
use serde::{Deserialize, Serialize};

use crate::auth::AuthenticatedUser;
use crate::auth_db::{
    AuthDb, AuthDbError, CreateTrackerLinkInput, TrackerLinkRecord, UpdateTrackerLinkInput,
};
use crate::{ApiError, AppState};

/// Allowlisted tracker service descriptors.
pub const TRACKER_SERVICES: &[TrackerServiceInfo] = &[
    TrackerServiceInfo {
        key: "anilist",
        display_name: "AniList",
        url_template: "https://anilist.co/manga/{remote_id}",
        self_hosted: false,
    },
    TrackerServiceInfo {
        key: "mal",
        display_name: "MyAnimeList",
        url_template: "https://myanimelist.net/manga/{remote_id}",
        self_hosted: false,
    },
    TrackerServiceInfo {
        key: "kitsu",
        display_name: "Kitsu",
        url_template: "https://kitsu.io/manga/{remote_id}",
        self_hosted: false,
    },
    TrackerServiceInfo {
        key: "mangaupdates",
        display_name: "MangaUpdates",
        url_template: "https://www.mangaupdates.com/series/{remote_id}",
        self_hosted: false,
    },
    TrackerServiceInfo {
        key: "shikimori",
        display_name: "Shikimori",
        url_template: "https://shikimori.one/mangas/{remote_id}",
        self_hosted: false,
    },
    TrackerServiceInfo {
        key: "komga",
        display_name: "Komga",
        url_template: "{base_url}/series/{remote_id}",
        self_hosted: true,
    },
    TrackerServiceInfo {
        key: "kavita",
        display_name: "Kavita",
        url_template: "{base_url}/library/{remote_id}",
        self_hosted: true,
    },
];

/// Static metadata describing a supported external tracker service.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct TrackerServiceInfo {
    pub key: &'static str,
    pub display_name: &'static str,
    pub url_template: &'static str,
    pub self_hosted: bool,
}

#[derive(Debug, Serialize)]
pub struct TrackerServicesResponse {
    pub services: Vec<TrackerServiceInfo>,
}

#[derive(Debug, Serialize)]
pub struct BookTrackersResponse {
    pub book_id: i64,
    pub book_uuid: String,
    pub trackers: Vec<TrackerLinkRecord>,
}

#[derive(Debug, Serialize)]
pub struct TrackerSingleResponse {
    pub tracker: TrackerLinkRecord,
}

#[derive(Debug, Serialize)]
pub struct DeleteTrackerResponse {
    pub deleted: bool,
    pub id: i64,
}

#[derive(Debug, Deserialize)]
pub struct CreateTrackerRequest {
    pub service: String,
    pub remote_id: String,
    #[serde(default)]
    pub remote_title: Option<String>,
    #[serde(default)]
    pub remote_url: Option<String>,
    #[serde(default = "default_tracker_status")]
    pub status: String,
    #[serde(default)]
    pub last_chapter_read: f64,
    #[serde(default)]
    pub total_chapters: Option<i64>,
    #[serde(default)]
    pub score: Option<f64>,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub finished_at: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateTrackerRequest {
    #[serde(default)]
    pub remote_title: Option<Option<String>>,
    #[serde(default)]
    pub remote_url: Option<Option<String>>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub last_chapter_read: Option<f64>,
    #[serde(default)]
    pub total_chapters: Option<Option<i64>>,
    #[serde(default)]
    pub score: Option<Option<f64>>,
    #[serde(default)]
    pub started_at: Option<Option<String>>,
    #[serde(default)]
    pub finished_at: Option<Option<String>>,
}

fn default_tracker_status() -> String {
    "reading".to_string()
}

/// Builds a sub-router exposing all external tracker endpoints for mounting into `AppState`.
pub fn trackers_router() -> Router<AppState> {
    Router::new()
        .route("/api/trackers/services", get(api_list_tracker_services))
        .route(
            "/api/books/{id}/trackers",
            get(api_list_book_trackers).post(api_create_book_tracker),
        )
        .route(
            "/api/books/{id}/trackers/{tracker_id}",
            patch(api_update_book_tracker).delete(api_delete_book_tracker),
        )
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

fn book_uuid_for_record(book: &BookRecord) -> String {
    book.uuid
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("book-{}", book.id))
}

fn map_auth_err(err: AuthDbError) -> ApiError {
    match err {
        AuthDbError::InvalidInput(msg) | AuthDbError::InvalidTimestamp(msg) => {
            ApiError::bad_request(msg)
        }
        AuthDbError::Conflict(msg) => ApiError::conflict(msg),
        other => ApiError::internal(other.to_string()),
    }
}

/// Validates and normalizes a tracker `service` key against the 7 allowlisted services.
pub fn validate_tracker_service(raw: &str) -> Result<String, ApiError> {
    let lower = raw.trim().to_ascii_lowercase();
    if TRACKER_SERVICES.iter().any(|s| s.key == lower) {
        Ok(lower)
    } else {
        Err(ApiError::bad_request(format!(
            "unsupported tracker service '{raw}'; allowed: anilist, mal, kitsu, mangaupdates, shikimori, komga, kavita"
        )))
    }
}

/// Validates a tracker `remote_id`: trimmed non-empty `[A-Za-z0-9._:-]{1,128}`.
pub fn validate_tracker_remote_id(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(ApiError::bad_request(
            "remote_id must be 1..=128 characters",
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return Err(ApiError::bad_request(
            "remote_id may only contain ASCII letters, digits, '.', '_', ':', or '-'",
        ));
    }
    Ok(trimmed.to_string())
}

/// Validates a tracker reading `status`.
pub fn validate_tracker_status(raw: &str) -> Result<String, ApiError> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "reading" | "completed" | "on_hold" | "dropped" | "plan_to_read" | "rereading" => Ok(lower),
        _ => Err(ApiError::bad_request(format!(
            "invalid tracker status '{raw}'; allowed: reading, completed, on_hold, dropped, plan_to_read, rereading"
        ))),
    }
}

/// Validates an optional tracker score in `0.0..=10.0`.
pub fn validate_tracker_score(score: Option<f64>) -> Result<Option<f64>, ApiError> {
    match score {
        None => Ok(None),
        Some(v) if v.is_finite() && (0.0..=10.0).contains(&v) => Ok(Some(v)),
        Some(v) => Err(ApiError::bad_request(format!(
            "score must be finite and within 0.0..=10.0, got {v}"
        ))),
    }
}

fn validate_non_negative_chapter(value: f64, label: &str) -> Result<f64, ApiError> {
    if value.is_finite() && value >= 0.0 {
        Ok(value)
    } else {
        Err(ApiError::bad_request(format!(
            "{label} must be finite and >= 0"
        )))
    }
}

fn parse_obfuscated_ipv4(host: &str) -> Option<Ipv4Addr> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Some(ip);
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut vals = Vec::with_capacity(parts.len());
    for p in &parts {
        if p.is_empty() {
            return None;
        }
        let v = if let Some(hex) = p.strip_prefix("0x").or_else(|| p.strip_prefix("0X")) {
            if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            u64::from_str_radix(hex, 16).ok()?
        } else if p.starts_with('0') && p.len() > 1 {
            if !p.bytes().all(|b| matches!(b, b'0'..=b'7')) {
                return None;
            }
            u64::from_str_radix(p, 8).ok()?
        } else {
            if !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            p.parse::<u64>().ok()?
        };
        vals.push(v);
    }
    let combined: u32 = match vals.len() {
        1 => u32::try_from(vals[0]).ok()?,
        2 => {
            if vals[0] > 0xff || vals[1] > 0x00ff_ffff {
                return None;
            }
            ((vals[0] as u32) << 24) | (vals[1] as u32)
        }
        3 => {
            if vals[0] > 0xff || vals[1] > 0xff || vals[2] > 0xffff {
                return None;
            }
            ((vals[0] as u32) << 24) | ((vals[1] as u32) << 16) | (vals[2] as u32)
        }
        4 => {
            if vals.iter().any(|&v| v > 0xff) {
                return None;
            }
            ((vals[0] as u32) << 24)
                | ((vals[1] as u32) << 16)
                | ((vals[2] as u32) << 8)
                | (vals[3] as u32)
        }
        _ => return None,
    };
    Some(Ipv4Addr::from(combined))
}

fn is_disallowed_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || is_cgnat
}

fn is_disallowed_tracker_host(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower == "metadata.google.internal"
        || lower == "metadata.goog"
    {
        return true;
    }
    if let Some(ip4) = parse_obfuscated_ipv4(&lower) {
        return is_disallowed_ipv4(ip4);
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => is_disallowed_ipv4(v4),
            IpAddr::V6(v6) => {
                let segs = v6.segments();
                let is_unique_local = (segs[0] & 0xfe00) == 0xfc00;
                let is_aws_ec2_imds = segs[0] == 0xfd00 && segs[1] == 0x0ec2;
                let is_v4_mapped_blocked = v6.to_ipv4_mapped().is_some_and(is_disallowed_ipv4);
                v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_unicast_link_local()
                    || v6.is_multicast()
                    || is_unique_local
                    || is_aws_ec2_imds
                    || is_v4_mapped_blocked
            }
        };
    }
    false
}

/// Strictly validates an optional `remote_url` for tracker links.
///
/// Requires `https://`, rejects credentials, control chars, backslashes, `localhost`,
/// and private/loopback/link-local/metadata IP addresses (including obfuscated IPv4
/// and IPv4-mapped IPv6).
pub fn validate_tracker_remote_url(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request("remote_url must not be empty"));
    }
    if trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(ApiError::bad_request(
            "remote_url must not contain whitespace or control characters",
        ));
    }
    let Some(rest) = trimmed
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .map(|_| &trimmed[8..])
    else {
        return Err(ApiError::bad_request(
            "remote_url must use https:// scheme",
        ));
    };

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('\\') {
        return Err(ApiError::bad_request("remote_url has invalid host"));
    }
    if authority.contains('@') {
        return Err(ApiError::bad_request(
            "remote_url must not contain embedded credentials",
        ));
    }

    let host = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((v6_host, after_close)) = after_open.split_once(']') else {
            return Err(ApiError::bad_request("remote_url has invalid IPv6 host"));
        };
        if let Some(port_str) = after_close.strip_prefix(':') {
            if port_str.is_empty() || port_str.parse::<u16>().is_err() {
                return Err(ApiError::bad_request("remote_url has invalid port"));
            }
        } else if !after_close.is_empty() {
            return Err(ApiError::bad_request("remote_url has invalid host"));
        }
        v6_host
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        if port_str.is_empty() || port_str.parse::<u16>().is_err() {
            return Err(ApiError::bad_request("remote_url has invalid port"));
        }
        h
    } else {
        authority
    };

    if host.is_empty() {
        return Err(ApiError::bad_request("remote_url is missing host"));
    }
    if is_disallowed_tracker_host(host) {
        return Err(ApiError::bad_request(
            "remote_url host is not allowed (private, loopback, or link-local address)",
        ));
    }
    Ok(trimmed.to_string())
}

fn normalize_optional_remote_url(raw: Option<String>) -> Result<Option<String>, ApiError> {
    match raw {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => validate_tracker_remote_url(&s).map(Some),
    }
}

fn normalize_optional_text(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// `GET /api/trackers/services` — lists the 7 supported external manga tracker services.
pub async fn api_list_tracker_services() -> Json<TrackerServicesResponse> {
    Json(TrackerServicesResponse {
        services: TRACKER_SERVICES.to_vec(),
    })
}

/// `GET /api/books/{id}/trackers` — lists tracker links for the book owned by the current user.
pub async fn api_list_book_trackers(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    req: Request,
) -> Result<Json<BookTrackersResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let book_uuid = book_uuid_for_record(&book);
    let trackers = auth_db
        .list_tracker_links_for_book(principal.user.id, &book_uuid)
        .await
        .map_err(map_auth_err)?;
    Ok(Json(BookTrackersResponse {
        book_id,
        book_uuid,
        trackers,
    }))
}

/// `POST /api/books/{id}/trackers` — links a book to an external manga tracker entry.
pub async fn api_create_book_tracker(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    req: Request,
) -> Result<(StatusCode, Json<TrackerSingleResponse>), ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read body: {e}")))?;
    let payload: CreateTrackerRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?;

    let service = validate_tracker_service(&payload.service)?;
    let remote_id = validate_tracker_remote_id(&payload.remote_id)?;
    let remote_url = normalize_optional_remote_url(payload.remote_url)?;
    let status = validate_tracker_status(&payload.status)?;
    let last_chapter_read =
        validate_non_negative_chapter(payload.last_chapter_read, "last_chapter_read")?;
    if let Some(total) = payload.total_chapters
        && total < 0
    {
        return Err(ApiError::bad_request("total_chapters must be >= 0"));
    }
    let score = validate_tracker_score(payload.score)?;

    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let book_uuid = book_uuid_for_record(&book);

    let tracker = auth_db
        .create_tracker_link(
            principal.user.id,
            CreateTrackerLinkInput {
                book_uuid,
                series_name: book.series.clone(),
                service,
                remote_id,
                remote_title: normalize_optional_text(payload.remote_title),
                remote_url,
                status,
                last_chapter_read,
                total_chapters: payload.total_chapters,
                score,
                started_at: normalize_optional_text(payload.started_at),
                finished_at: normalize_optional_text(payload.finished_at),
                updated_at: None,
            },
        )
        .await
        .map_err(map_auth_err)?;

    Ok((
        StatusCode::CREATED,
        Json(TrackerSingleResponse { tracker }),
    ))
}

/// `PATCH /api/books/{id}/trackers/{tracker_id}` — updates an existing tracker link.
pub async fn api_update_book_tracker(
    State(state): State<AppState>,
    AxumPath((book_id, tracker_id)): AxumPath<(i64, i64)>,
    req: Request,
) -> Result<Json<TrackerSingleResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read body: {e}")))?;
    let payload: UpdateTrackerRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?;

    let remote_url = match payload.remote_url {
        None => None,
        Some(inner) => Some(normalize_optional_remote_url(inner)?),
    };
    let status = match payload.status {
        None => None,
        Some(s) => Some(validate_tracker_status(&s)?),
    };
    let last_chapter_read = match payload.last_chapter_read {
        None => None,
        Some(v) => Some(validate_non_negative_chapter(v, "last_chapter_read")?),
    };
    if let Some(Some(total)) = payload.total_chapters
        && total < 0
    {
        return Err(ApiError::bad_request("total_chapters must be >= 0"));
    }
    let score = match payload.score {
        None => None,
        Some(inner) => Some(validate_tracker_score(inner)?),
    };

    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let book_uuid = book_uuid_for_record(&book);

    let tracker = auth_db
        .update_tracker_link(
            principal.user.id,
            &book_uuid,
            tracker_id,
            UpdateTrackerLinkInput {
                remote_title: payload.remote_title.map(normalize_optional_text),
                remote_url,
                status,
                last_chapter_read,
                total_chapters: payload.total_chapters,
                score,
                started_at: payload.started_at.map(normalize_optional_text),
                finished_at: payload.finished_at.map(normalize_optional_text),
            },
        )
        .await
        .map_err(map_auth_err)?
        .ok_or_else(|| ApiError::not_found(format!("tracker {tracker_id} not found")))?;

    Ok(Json(TrackerSingleResponse { tracker }))
}

/// `DELETE /api/books/{id}/trackers/{tracker_id}` — deletes a tracker link owned by the user.
pub async fn api_delete_book_tracker(
    State(state): State<AppState>,
    AxumPath((book_id, tracker_id)): AxumPath<(i64, i64)>,
    req: Request,
) -> Result<Json<DeleteTrackerResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let book_uuid = book_uuid_for_record(&book);

    let deleted = auth_db
        .delete_tracker_link(principal.user.id, &book_uuid, tracker_id)
        .await
        .map_err(map_auth_err)?;
    if !deleted {
        return Err(ApiError::not_found(format!(
            "tracker {tracker_id} not found"
        )));
    }
    Ok(Json(DeleteTrackerResponse {
        deleted: true,
        id: tracker_id,
    }))
}
