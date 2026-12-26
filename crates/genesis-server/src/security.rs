//! Defensive HTTP security middleware, authentication rate limiting, CSRF `Origin` guard,
//! admin RBAC helper, outbound URL validation, and bounded response-body helpers.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Request};
use axum::http::{Extensions, HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use cookie::Cookie;
use serde_json::json;

use crate::auth::{AuthenticatedUser, LEGACY_SESSION_COOKIE_NAME, SESSION_COOKIE_NAME};
use crate::{ApiError, AppState, is_allowed_desktop_origin};

/// Default sliding-window duration for failed authentication rate limiting.
pub const AUTH_RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
/// Default maximum failed authentication attempts permitted per key within the window.
pub const AUTH_RATE_LIMIT_MAX_FAILURES: usize = 10;
/// Maximum number of distinct keys retained in the in-memory rate limiter.
const MAX_RATE_LIMIT_KEYS: usize = 10_000;
/// Default upper bound for outbound HTTP response bodies read into memory (16 MiB).
pub const MAX_OUTBOUND_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Returns `true` when `path` is `/api` or under `/api/`.
fn is_api_path(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

/// Returns `true` when `path` is `/api/auth` or under `/api/auth/`.
fn is_auth_path(path: &str) -> bool {
    path == "/api/auth" || path.starts_with("/api/auth/")
}

fn has_bearer_auth(headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| {
            let trimmed = raw.trim_start();
            trimmed
                .get(..7)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bearer "))
        })
}

fn has_session_cookie(headers: &HeaderMap) -> bool {
    for hv in headers.get_all(header::COOKIE) {
        let Ok(raw) = hv.to_str() else {
            continue;
        };
        for part in raw.split(';') {
            if let Ok(parsed) = Cookie::parse(part.trim().to_string())
                && (parsed.name() == SESSION_COOKIE_NAME
                    || parsed.name() == LEGACY_SESSION_COOKIE_NAME)
                && !parsed.value().trim().is_empty()
            {
                return true;
            }
        }
    }
    false
}

/// Global HTTP security response headers middleware.
///
/// Preserves existing `X-Content-Type-Options` and route-specific `Content-Security-Policy`
/// headers (e.g. sandbox CSP on EPUB assets and comic pages) without restricting the Leptos
/// WASM application served at `/`. Sets `Cache-Control: no-store` on `/api/auth/*`.
pub async fn security_headers_middleware(req: Request, next: Next) -> Response {
    let auth_path = is_auth_path(req.uri().path());
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();

    headers
        .entry(header::X_CONTENT_TYPE_OPTIONS)
        .or_insert_with(|| HeaderValue::from_static("nosniff"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("camera=(), geolocation=(), payment=()"),
    );
    if auth_path {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        );
    }

    resp
}

/// Sliding-window in-memory tracker for failed authentication attempts.
pub struct AuthRateLimiter {
    max_failures: usize,
    window: Duration,
    attempts: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl Default for AuthRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthRateLimiter {
    /// Creates a rate limiter allowing [`AUTH_RATE_LIMIT_MAX_FAILURES`] failures per
    /// [`AUTH_RATE_LIMIT_WINDOW`].
    pub fn new() -> Self {
        Self::with_limits(AUTH_RATE_LIMIT_MAX_FAILURES, AUTH_RATE_LIMIT_WINDOW)
    }

    /// Creates a rate limiter with explicit failure threshold and window duration.
    pub fn with_limits(max_failures: usize, window: Duration) -> Self {
        Self {
            max_failures: max_failures.max(1),
            window,
            attempts: Mutex::new(HashMap::new()),
        }
    }

    /// Builds a normalized rate-limit key from username and optional peer IP.
    pub fn key(username: &str, client_ip: Option<IpAddr>) -> String {
        let user = username.trim().to_ascii_lowercase();
        match client_ip {
            Some(ip) => format!("{user}|{ip}"),
            None => user,
        }
    }

    /// Extracts the peer socket IP from Axum request extensions when `ConnectInfo` is present.
    pub fn client_ip_from_extensions(extensions: &Extensions) -> Option<IpAddr> {
        extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ci| ci.0.ip())
    }

    fn prune_queue(queue: &mut VecDeque<Instant>, now: Instant, window: Duration) {
        while let Some(&ts) = queue.front() {
            if now.duration_since(ts) >= window {
                queue.pop_front();
            } else {
                break;
            }
        }
    }

    /// Returns `Ok(())` if `key` may attempt authentication, or `Err(retry_after_secs)` if locked.
    pub fn check(&self, key: &str) -> Result<(), u64> {
        let now = Instant::now();
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        let Some(queue) = map.get_mut(key) else {
            return Ok(());
        };
        Self::prune_queue(queue, now, self.window);
        if queue.is_empty() {
            map.remove(key);
            return Ok(());
        }
        if queue.len() >= self.max_failures {
            let oldest = *queue.front().expect("non-empty queue");
            let remaining = self.window.saturating_sub(now.duration_since(oldest));
            let secs = remaining.as_secs().max(1);
            return Err(secs);
        }
        Ok(())
    }

    /// Records a failed authentication attempt for `key`.
    pub fn record_failure(&self, key: &str) {
        let now = Instant::now();
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= MAX_RATE_LIMIT_KEYS && !map.contains_key(key) {
            map.retain(|_, q| {
                Self::prune_queue(q, now, self.window);
                !q.is_empty()
            });
            if map.len() >= MAX_RATE_LIMIT_KEYS
                && let Some(evict_key) = map
                    .iter()
                    .min_by_key(|(_, q)| q.back().copied().unwrap_or(now))
                    .map(|(k, _)| k.clone())
            {
                map.remove(&evict_key);
            }
        }
        let queue = map.entry(key.to_string()).or_default();
        Self::prune_queue(queue, now, self.window);
        queue.push_back(now);
    }

    /// Clears recorded failures for `key` after a successful login.
    pub fn reset(&self, key: &str) {
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(key);
    }
}

/// Builds a `429 Too Many Requests` response with `Retry-After`.
pub fn too_many_requests_response(retry_after_secs: u64) -> Response {
    let mut resp = (
        StatusCode::TOO_MANY_REQUESTS,
        axum::Json(json!({ "error": "too many failed authentication attempts" })),
    )
        .into_response();
    if let Ok(val) = HeaderValue::from_str(&retry_after_secs.max(1).to_string()) {
        resp.headers_mut().insert(header::RETRY_AFTER, val);
    }
    resp
}

fn parse_host_port(authority: &str) -> Option<(String, Option<u16>)> {
    if authority.is_empty()
        || authority.contains(['/', '?', '#', '\\', '@'])
        || authority.bytes().any(|b| b <= 0x20 || b == 0x7f)
    {
        return None;
    }
    if let Some(after_open) = authority.strip_prefix('[') {
        let (v6, after_close) = after_open.split_once(']')?;
        if v6.is_empty() {
            return None;
        }
        let port = if let Some(port_str) = after_close.strip_prefix(':') {
            Some(port_str.parse::<u16>().ok()?)
        } else if after_close.is_empty() {
            None
        } else {
            return None;
        };
        Some((v6.to_ascii_lowercase(), port))
    } else if let Some((host, port_str)) = authority.rsplit_once(':') {
        if host.is_empty() || host.contains(':') {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        Some((host.to_ascii_lowercase(), Some(port)))
    } else {
        Some((authority.to_ascii_lowercase(), None))
    }
}

fn origin_matches_host(origin: &str, host_header: &str) -> bool {
    let trimmed = origin.trim();
    let (default_port, authority) = if let Some(rest) = trimmed
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("http://"))
        .map(|_| &trimmed[7..])
    {
        (80u16, rest)
    } else if let Some(rest) = trimmed
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .map(|_| &trimmed[8..])
    {
        (443u16, rest)
    } else {
        return false;
    };

    let Some((orig_host, orig_port)) = parse_host_port(authority) else {
        return false;
    };
    let Some((req_host, req_port)) = parse_host_port(host_header.trim()) else {
        return false;
    };

    if orig_host != req_host {
        return false;
    }
    orig_port.unwrap_or(default_port) == req_port.unwrap_or(default_port)
}

/// CSRF `Origin` guard middleware for cookie-authenticated state-changing `/api/*` requests.
///
/// Skips requests with no `Origin` header (native/CLI/OPDS clients), requests authenticated via
/// `Authorization: Bearer ...`, and requests without the session cookie. Allows desktop/loopback
/// origins via [`is_allowed_desktop_origin`] or same-origin `Host` matches.
pub async fn csrf_origin_middleware(req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let state_changing = matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );
    if is_api_path(path) && state_changing {
        let headers = req.headers();
        if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok())
            && !has_bearer_auth(headers)
            && has_session_cookie(headers)
        {
            let allowed = is_allowed_desktop_origin(origin)
                || headers
                    .get(header::HOST)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|host| origin_matches_host(origin, host));
            if !allowed {
                return ApiError::forbidden("cross-origin request blocked by CSRF guard")
                    .into_response();
            }
        }
    }

    next.run(req).await
}

/// Enforces `admin` role when `state.auth_required` is `true`, returning `403 Forbidden`
/// if the request lacks an `AuthenticatedUser` with `user.role == "admin"`.
///
/// Preserves local `--no-auth` desktop mode (`state.auth_required == false`).
pub fn require_admin_if_auth_enabled(
    state: &AppState,
    req_extensions: &Extensions,
) -> Result<(), ApiError> {
    if !state.auth_required {
        return Ok(());
    }
    match req_extensions.get::<AuthenticatedUser>() {
        Some(principal) if principal.user.role == "admin" => Ok(()),
        _ => Err(ApiError::forbidden("admin role required")),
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

fn is_blocked_metadata_host(host: &str) -> bool {
    let without_zone = host.split_once('%').map_or(host, |(h, _)| h);
    let lower = without_zone.trim_end_matches('.').to_ascii_lowercase();
    if lower == "metadata.google.internal" || lower == "metadata.goog" {
        return true;
    }
    if let Some(ip4) = parse_obfuscated_ipv4(&lower) {
        return ip4.is_link_local();
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => v4.is_link_local(),
            IpAddr::V6(v6) => {
                let segs = v6.segments();
                let is_aws_ec2_imds = segs[0] == 0xfd00 && segs[1] == 0x0ec2;
                let is_v4_mapped_ll = v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.is_link_local());
                v6.is_unicast_link_local() || is_aws_ec2_imds || is_v4_mapped_ll
            }
        };
    }
    false
}

/// Validates an outbound HTTP/HTTPS URL, rejecting non-HTTP(S) schemes and cloud metadata
/// endpoints while permitting explicit LAN/loopback hosts for self-hosted services.
pub fn validate_http_url_no_metadata(raw: &str, label: &str) -> Result<(), ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(ApiError::bad_request(format!("invalid {label} URL")));
    }
    let rest = if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
    {
        &trimmed[7..]
    } else if trimmed
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        &trimmed[8..]
    } else {
        return Err(ApiError::bad_request(format!(
            "{label} must use http or https scheme"
        )));
    };

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('\\') {
        return Err(ApiError::bad_request(format!("{label} has invalid host")));
    }
    let hostport = authority
        .rsplit_once('@')
        .map_or(authority, |(_, hp)| hp);
    if hostport.is_empty() {
        return Err(ApiError::bad_request(format!("{label} is missing host")));
    }

    let host = if let Some(after_open) = hostport.strip_prefix('[') {
        let Some((v6_host, after_close)) = after_open.split_once(']') else {
            return Err(ApiError::bad_request(format!(
                "{label} has invalid IPv6 host"
            )));
        };
        if let Some(port_str) = after_close.strip_prefix(':') {
            if port_str.is_empty() || port_str.parse::<u16>().is_err() {
                return Err(ApiError::bad_request(format!("{label} has invalid port")));
            }
        } else if !after_close.is_empty() {
            return Err(ApiError::bad_request(format!("{label} has invalid host")));
        }
        v6_host
    } else if let Some((h, port_str)) = hostport.rsplit_once(':') {
        if port_str.is_empty() || port_str.parse::<u16>().is_err() {
            return Err(ApiError::bad_request(format!("{label} has invalid port")));
        }
        h
    } else {
        hostport
    };

    if host.is_empty() {
        return Err(ApiError::bad_request(format!("{label} is missing host")));
    }
    if is_blocked_metadata_host(host) {
        return Err(ApiError::bad_request(format!(
            "{label} host is not allowed (link-local or cloud metadata address)"
        )));
    }
    Ok(())
}

/// Validates an outbound URL string and returns the parsed [`Uri`].
///
/// Requires `http` or `https` scheme only, unconditionally blocks cloud metadata and
/// link-local endpoints (`169.254.169.254`, `::ffff:169.254.169.254`,
/// `metadata.google.internal`, `metadata.goog`, `fd00:ec2::254`, etc.), and allows explicit
/// loopback/LAN hosts for user-configured home servers.
pub fn validate_outbound_url(raw: &str) -> Result<Uri, ApiError> {
    validate_http_url_no_metadata(raw, "url")?;
    let trimmed = raw.trim();
    let uri = trimmed
        .parse::<Uri>()
        .map_err(|e| ApiError::bad_request(format!("invalid url: {e}")))?;
    match uri.scheme_str().map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("http") | Some("https") => {}
        _ => return Err(ApiError::bad_request("url must use http or https scheme")),
    }
    if uri.host().is_none_or(str::is_empty) {
        return Err(ApiError::bad_request("url is missing host"));
    }
    Ok(uri)
}

/// Reads an HTTP body into memory up to `limit` bytes, returning `400 Bad Request` if exceeded.
pub async fn read_bounded_body(body: Body, limit: usize) -> Result<Bytes, ApiError> {
    axum::body::to_bytes(body, limit)
        .await
        .map_err(|e| ApiError::bad_request(format!("body exceeds size limit ({limit} bytes): {e}")))
}

/// Validates that a response payload length does not exceed `limit` bytes.
pub fn ensure_bounded_size(len: usize, limit: usize) -> Result<(), ApiError> {
    if len > limit {
        return Err(ApiError::bad_request(format!(
            "response body exceeds maximum allowed size of {limit} bytes"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_session_cookie_recognizes_genesis_and_legacy() {
        let mut genesis = HeaderMap::new();
        genesis.insert(
            header::COOKIE,
            HeaderValue::from_static("genesis_session=abc"),
        );
        assert!(has_session_cookie(&genesis));

        let mut legacy = HeaderMap::new();
        legacy.insert(
            header::COOKIE,
            HeaderValue::from_static("calibre_session=xyz"),
        );
        assert!(has_session_cookie(&legacy));

        let mut other = HeaderMap::new();
        other.insert(header::COOKIE, HeaderValue::from_static("unrelated=1"));
        assert!(!has_session_cookie(&other));
    }
}
