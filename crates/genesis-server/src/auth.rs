//! Authentication endpoints, JWT/cookie/Basic middleware, and Whispersync sync handlers.

use axum::Json;
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use chrono::{Duration, Utc};
use cookie::time::Duration as CookieDuration;
use cookie::{Cookie, SameSite};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth_db::{AuthDb, AuthDbError, ReadingPositionRecord, UpsertPositionInput, UserInfo, hash_token};
use crate::security::{AuthRateLimiter, too_many_requests_response};
use crate::{ApiError, AppState};

pub const SESSION_COOKIE_NAME: &str = "genesis_session";
pub const LEGACY_SESSION_COOKIE_NAME: &str = "calibre_session";
const SESSION_TTL_HOURS: i64 = 24 * 7;
const MIN_PASSWORD_LEN: usize = 8;

/// Claims encoded in signed HS256 JWT tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: i64,
    pub username: String,
    pub role: String,
    pub jti: String,
    pub iat: usize,
    pub exp: usize,
}

/// Authenticated principal attached to request extensions by [`auth_middleware`].
#[derive(Debug, Clone)]
pub struct AuthenticatedUser {
    pub user: UserInfo,
    pub session_token_hash: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Serialize)]
pub struct AuthResponse {
    pub token: String,
    pub user: UserInfo,
}

#[derive(Debug, Serialize)]
pub struct MeResponse {
    pub user: UserInfo,
}

#[derive(Debug, Serialize)]
pub struct LogoutResponse {
    pub ok: bool,
}

#[derive(Debug, Serialize)]
pub struct PositionsResponse {
    pub book_uuid: String,
    pub positions: Vec<ReadingPositionRecord>,
}

#[derive(Debug, Serialize)]
pub struct UpsertPositionResponse {
    pub position: ReadingPositionRecord,
    pub applied: bool,
}

fn map_auth_err(err: AuthDbError) -> ApiError {
    match err {
        AuthDbError::UserExists(msg) => ApiError::conflict(format!("username already exists: {msg}")),
        AuthDbError::InvalidRole(msg) | AuthDbError::InvalidTimestamp(msg) => {
            ApiError::bad_request(msg)
        }
        other => ApiError::internal(other.to_string()),
    }
}

fn require_auth_db(state: &AppState) -> Result<&AuthDb, ApiError> {
    state
        .auth_db
        .as_deref()
        .ok_or_else(|| ApiError::internal("authentication store is not configured"))
}

fn build_session_cookie(token: &str, secure: bool) -> HeaderValue {
    let cookie = Cookie::build((SESSION_COOKIE_NAME, token.to_string()))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .secure(secure)
        .max_age(CookieDuration::hours(SESSION_TTL_HOURS))
        .build();
    HeaderValue::from_str(&cookie.to_string()).expect("valid session cookie header")
}

fn build_clear_cookie(secure: bool) -> HeaderValue {
    let cookie = Cookie::build((SESSION_COOKIE_NAME, ""))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .secure(secure)
        .max_age(CookieDuration::seconds(0))
        .build();
    HeaderValue::from_str(&cookie.to_string()).expect("valid clear cookie header")
}

fn issue_jwt(auth_db: &AuthDb, user: &UserInfo) -> Result<(String, String, chrono::DateTime<Utc>), ApiError> {
    let now = Utc::now();
    let expires_at = now + Duration::hours(SESSION_TTL_HOURS);
    let claims = Claims {
        sub: user.id,
        username: user.username.clone(),
        role: user.role.clone(),
        jti: Uuid::new_v4().to_string(),
        iat: now.timestamp() as usize,
        exp: expires_at.timestamp() as usize,
    };
    let token = encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(auth_db.jwt_secret()),
    )
    .map_err(|e| ApiError::internal(format!("jwt signing failed: {e}")))?;
    let token_hash = hash_token(&token);
    Ok((token, token_hash, expires_at))
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let rest = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?;
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn extract_cookie_token(headers: &HeaderMap) -> Option<String> {
    let mut legacy_fallback: Option<String> = None;
    for hv in headers.get_all(header::COOKIE) {
        let Ok(raw) = hv.to_str() else {
            continue;
        };
        for part in raw.split(';') {
            if let Ok(parsed) = Cookie::parse(part.trim().to_string()) {
                let val = parsed.value().trim();
                if val.is_empty() {
                    continue;
                }
                if parsed.name() == SESSION_COOKIE_NAME {
                    return Some(val.to_string());
                }
                if legacy_fallback.is_none() && parsed.name() == LEGACY_SESSION_COOKIE_NAME {
                    legacy_fallback = Some(val.to_string());
                }
            }
        }
    }
    legacy_fallback
}

fn extract_basic_credentials(headers: &HeaderMap) -> Option<(String, String)> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let encoded = value
        .strip_prefix("Basic ")
        .or_else(|| value.strip_prefix("basic "))?
        .trim();
    let decoded = BASE64_STD.decode(encoded).ok()?;
    let pair = String::from_utf8(decoded).ok()?;
    let (user, pass) = pair.split_once(':')?;
    Some((user.to_string(), pass.to_string()))
}

async fn authenticate_jwt(auth_db: &AuthDb, token: &str) -> Option<AuthenticatedUser> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.validate_exp = true;
    let token_data = decode::<Claims>(
        token,
        &DecodingKey::from_secret(auth_db.jwt_secret()),
        &validation,
    )
    .ok()?;
    let token_hash = hash_token(token);
    if !auth_db.is_session_active(&token_hash).await.ok()? {
        return None;
    }
    let user = auth_db.get_user_by_id(token_data.claims.sub).await.ok()??;
    Some(AuthenticatedUser {
        user,
        session_token_hash: Some(token_hash),
    })
}

async fn resolve_principal(
    auth_db: &AuthDb,
    headers: &HeaderMap,
    allow_basic: bool,
) -> Option<AuthenticatedUser> {
    if let Some(token) = extract_bearer_token(headers)
        && let Some(principal) = authenticate_jwt(auth_db, token).await
    {
        return Some(principal);
    }
    if let Some(token) = extract_cookie_token(headers)
        && let Some(principal) = authenticate_jwt(auth_db, &token).await
    {
        return Some(principal);
    }
    if allow_basic
        && let Some((username, password)) = extract_basic_credentials(headers)
        && let Ok(Some(user)) = auth_db.verify_credentials(&username, &password).await
    {
        return Some(AuthenticatedUser {
            user,
            session_token_hash: None,
        });
    }
    None
}

fn is_opds_path(path: &str) -> bool {
    path == "/opds" || path.starts_with("/opds/")
}

fn is_api_path(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

fn is_public_api_path(path: &str) -> bool {
    matches!(path, "/api/health" | "/api/auth/login" | "/api/auth/register")
}

fn unauthorized_response(opds_challenge: bool, msg: &str) -> Response {
    let mut resp = ApiError::unauthorized(msg).into_response();
    if opds_challenge {
        resp.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Basic realm=\"Genesis OPDS\", charset=\"UTF-8\""),
        );
    }
    resp
}

/// Axum middleware enforcing JWT cookie/Bearer authentication for `/api/*` and
/// JWT cookie/Bearer or HTTP Basic auth for `/opds/*`.
pub async fn auth_middleware(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let opds = is_opds_path(&path);
    let protected = state.auth_required && ((is_api_path(&path) && !is_public_api_path(&path)) || opds);

    if let Some(auth_db) = state.auth_db.as_deref() {
        if let Some(principal) = resolve_principal(auth_db, req.headers(), false).await {
            req.extensions_mut().insert(principal);
            return next.run(req).await;
        }
        if opds
            && let Some((username, password)) = extract_basic_credentials(req.headers())
        {
            let client_ip = AuthRateLimiter::client_ip_from_extensions(req.extensions());
            let rate_key = AuthRateLimiter::key(&username, client_ip);
            if let Err(retry_after) = state.auth_rate_limiter.check(&rate_key) {
                return too_many_requests_response(retry_after);
            }
            match auth_db.verify_credentials(&username, &password).await {
                Ok(Some(user)) => {
                    state.auth_rate_limiter.reset(&rate_key);
                    req.extensions_mut().insert(AuthenticatedUser {
                        user,
                        session_token_hash: None,
                    });
                    return next.run(req).await;
                }
                Ok(None) | Err(_) => {
                    state.auth_rate_limiter.record_failure(&rate_key);
                }
            }
        }
    }

    if protected {
        return unauthorized_response(opds, "authentication required");
    }

    // ONLY when auth is explicitly disabled (`auth_required == false`, e.g. embedded desktop
    // loopback or `--no-auth`) and `AuthDb` is attached, resolve the idempotent local desktop
    // user so user-scoped API routes (voice cloning, annotations, media servers, sync) work
    // seamlessly without login. When `auth_required == true`, unauthenticated requests always
    // return 401 in the `if protected` branch above.
    if !state.auth_required
        && is_api_path(&path)
        && !is_public_api_path(&path)
        && let Some(auth_db) = state.auth_db.as_deref()
        && let Ok(user) = auth_db.ensure_local_desktop_user().await
    {
        req.extensions_mut().insert(AuthenticatedUser {
            user,
            session_token_hash: None,
        });
    }

    next.run(req).await
}

/// `POST /api/auth/register` — bootstraps the first admin user when 0 users exist;
/// afterwards requires an authenticated admin session.
pub async fn api_auth_register(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<RegisterRequest>,
) -> Result<Response, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let username = body.username.trim();
    if username.is_empty() || body.password.is_empty() {
        return Err(ApiError::bad_request("username and password are required"));
    }

    let count = auth_db.user_count().await.map_err(map_auth_err)?;
    let role = if count == 0 {
        "admin".to_string()
    } else {
        let Some(principal) = resolve_principal(auth_db, &headers, false).await else {
            return Err(ApiError::unauthorized("admin authentication required to register new users"));
        };
        if principal.user.role != "admin" {
            return Err(ApiError::forbidden("admin role required to register new users"));
        }
        body.role.unwrap_or_else(|| "member".to_string())
    };
    if body.password.len() < MIN_PASSWORD_LEN {
        return Err(ApiError::bad_request("password must be at least 8 characters"));
    }

    let user = auth_db
        .create_user(username, &body.password, &role)
        .await
        .map_err(map_auth_err)?;
    let (token, token_hash, expires_at) = issue_jwt(auth_db, &user)?;
    auth_db
        .create_session(user.id, &token_hash, expires_at)
        .await
        .map_err(map_auth_err)?;

    let mut resp = (StatusCode::CREATED, Json(AuthResponse { token: token.clone(), user })).into_response();
    resp.headers_mut()
        .insert(header::SET_COOKIE, build_session_cookie(&token, state.cookie_secure));
    Ok(resp)
}

/// `POST /api/auth/login` — verifies Argon2id password and issues signed JWT + HttpOnly cookie.
pub async fn api_auth_login(
    State(state): State<AppState>,
    req: Request,
) -> Result<Response, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let client_ip = AuthRateLimiter::client_ip_from_extensions(req.extensions());
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read login body: {e}")))?;
    let body: LoginRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?;
    let username = body.username.trim();
    if username.is_empty() || body.password.is_empty() {
        return Err(ApiError::bad_request("username and password are required"));
    }

    let rate_key = AuthRateLimiter::key(username, client_ip);
    if let Err(retry_after) = state.auth_rate_limiter.check(&rate_key) {
        return Ok(too_many_requests_response(retry_after));
    }

    let Some(user) = auth_db
        .verify_credentials(username, &body.password)
        .await
        .map_err(map_auth_err)?
    else {
        state.auth_rate_limiter.record_failure(&rate_key);
        return Err(ApiError::unauthorized("invalid username or password"));
    };

    state.auth_rate_limiter.reset(&rate_key);

    let (token, token_hash, expires_at) = issue_jwt(auth_db, &user)?;
    auth_db
        .create_session(user.id, &token_hash, expires_at)
        .await
        .map_err(map_auth_err)?;

    let cookie_val = build_session_cookie(&token, state.cookie_secure);
    let mut resp = (StatusCode::OK, Json(AuthResponse { token, user })).into_response();
    resp.headers_mut().insert(header::SET_COOKIE, cookie_val);
    Ok(resp)
}

/// `POST /api/auth/logout` — revokes the active session in SeaORM and clears the session cookie.
pub async fn api_auth_logout(
    State(state): State<AppState>,
    req: Request,
) -> Result<Response, ApiError> {
    let auth_db = require_auth_db(&state)?;
    if let Some(principal) = req.extensions().get::<AuthenticatedUser>() {
        if let Some(hash) = &principal.session_token_hash {
            auth_db.revoke_session(hash).await.map_err(map_auth_err)?;
        }
    } else if let Some(token) = extract_bearer_token(req.headers()) {
        auth_db
            .revoke_session(&hash_token(token))
            .await
            .map_err(map_auth_err)?;
    } else if let Some(token) = extract_cookie_token(req.headers()) {
        auth_db
            .revoke_session(&hash_token(&token))
            .await
            .map_err(map_auth_err)?;
    }

    let mut resp = (StatusCode::OK, Json(LogoutResponse { ok: true })).into_response();
    resp.headers_mut()
        .insert(header::SET_COOKIE, build_clear_cookie(state.cookie_secure));
    Ok(resp)
}

/// `GET /api/auth/me` — returns the currently authenticated user.
pub async fn api_auth_me(
    req: Request,
) -> Result<Json<MeResponse>, ApiError> {
    let principal = req
        .extensions()
        .get::<AuthenticatedUser>()
        .ok_or_else(|| ApiError::unauthorized("authentication required"))?;
    Ok(Json(MeResponse {
        user: principal.user.clone(),
    }))
}

/// `GET /api/sync/position/{book_uuid}` — returns all editions' saved anchors for the user.
pub async fn api_sync_get_positions(
    State(state): State<AppState>,
    AxumPath(book_uuid): AxumPath<String>,
    req: Request,
) -> Result<Json<PositionsResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = req
        .extensions()
        .get::<AuthenticatedUser>()
        .ok_or_else(|| ApiError::unauthorized("authentication required"))?;
    let positions = auth_db
        .get_positions(principal.user.id, &book_uuid)
        .await
        .map_err(map_auth_err)?;
    Ok(Json(PositionsResponse {
        book_uuid,
        positions,
    }))
}

/// `PUT /api/sync/position/{book_uuid}` — atomic monotonic upsert for a reading position.
pub async fn api_sync_put_position(
    State(state): State<AppState>,
    AxumPath(book_uuid): AxumPath<String>,
    req: Request,
) -> Result<Json<UpsertPositionResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = req
        .extensions()
        .get::<AuthenticatedUser>()
        .cloned()
        .ok_or_else(|| ApiError::unauthorized("authentication required"))?;

    let bytes = axum::body::to_bytes(req.into_body(), 1024 * 64)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read body: {e}")))?;
    let input: UpsertPositionInput = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?;
    if input.edition.trim().is_empty() {
        return Err(ApiError::bad_request("edition is required"));
    }

    let outcome = auth_db
        .upsert_position(principal.user.id, &book_uuid, input)
        .await
        .map_err(map_auth_err)?;
    Ok(Json(UpsertPositionResponse {
        position: outcome.position,
        applied: outcome.applied,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_cookie_token_prefers_genesis_and_falls_back_to_legacy() {
        let mut both = HeaderMap::new();
        both.insert(
            header::COOKIE,
            HeaderValue::from_static("calibre_session=legacy-tok; genesis_session=new-tok"),
        );
        assert_eq!(extract_cookie_token(&both).as_deref(), Some("new-tok"));

        let mut legacy = HeaderMap::new();
        legacy.insert(
            header::COOKIE,
            HeaderValue::from_static("other=1; calibre_session=legacy-tok"),
        );
        assert_eq!(extract_cookie_token(&legacy).as_deref(), Some("legacy-tok"));

        let mut empty = HeaderMap::new();
        empty.insert(
            header::COOKIE,
            HeaderValue::from_static("genesis_session=; calibre_session=legacy-tok"),
        );
        assert_eq!(extract_cookie_token(&empty).as_deref(), Some("legacy-tok"));
    }
}
