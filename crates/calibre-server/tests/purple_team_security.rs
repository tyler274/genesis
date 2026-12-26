#![deny(warnings)]
//! Defensive purple-team security regression tests for `calibre-server`.

use std::fs;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD};
use calibre_db::{Library, NewBook};
use calibre_formats::{Block, BlockKind, Chapter, Document, write_epub_bytes, write_epub_entry};
use calibre_server::auth::SESSION_COOKIE_NAME;
use calibre_server::auth_db::AuthDb;
use calibre_server::security::{
    AUTH_RATE_LIMIT_MAX_FAILURES, MAX_OUTBOUND_RESPONSE_BYTES, ensure_bounded_size,
    validate_outbound_url,
};
use calibre_server::{AppState, build_router};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt as _;

struct SecurityFixture {
    _tmp: TempDir,
    router: Router,
    book_id: i64,
    admin_token: String,
    member_token: String,
    member_cookie: String,
    other_lib_dir: std::path::PathBuf,
    voicebox_dir: std::path::PathBuf,
}

async fn send(router: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let resp = router.clone().oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp.into_body().collect().await.expect("body").to_bytes();
    (status, headers, body.to_vec())
}

fn json_req(method: Method, uri: &str, payload: Value, auth: Option<&str>) -> Request<Body> {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(a) = auth {
        b = b.header(header::AUTHORIZATION, a);
    }
    b.body(Body::from(payload.to_string())).expect("req")
}

fn extract_session_cookie(headers: &HeaderMap) -> String {
    let raw = headers
        .get(header::SET_COOKIE)
        .expect("set-cookie header")
        .to_str()
        .expect("utf-8 cookie");
    let kv = raw.split(';').next().expect("cookie pair");
    assert!(
        kv.starts_with(&format!("{SESSION_COOKIE_NAME}=")),
        "unexpected cookie: {kv}"
    );
    kv.to_string()
}

fn sample_epub_with_svg() -> Vec<u8> {
    let ch = Chapter::from_blocks(
        "Ch 1",
        vec![Block::new("b0", BlockKind::Paragraph, "c1#0", "Hello.")],
    );
    let mut doc = Document::new("Security Test Book", "EPUB", vec![ch]);
    doc.authors = vec!["Tester".to_string()];
    let epub = write_epub_bytes(&doc).expect("write epub");
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
    write_epub_entry(&epub, "OEBPS/images/test.svg", svg).expect("embed svg")
}

async fn setup_fixture() -> SecurityFixture {
    let tmp = TempDir::new().expect("tempdir");
    let lib_dir = tmp.path().join("lib");
    let other_lib_dir = tmp.path().join("other_lib");
    let state_dir = tmp.path().join("state");
    let voicebox_dir = tmp.path().join("voicebox");
    fs::create_dir_all(&state_dir).expect("state dir");
    fs::create_dir_all(&voicebox_dir).expect("voicebox dir");

    let lib = Library::create(&lib_dir).await.expect("create lib");
    let _other_lib = Library::create(&other_lib_dir).await.expect("create other lib");

    let epub_path = tmp.path().join("sec.epub");
    fs::write(&epub_path, sample_epub_with_svg()).expect("write epub");
    let mut nb = NewBook::new("Security Test Book");
    nb.authors = vec!["Tester".to_string()];
    nb.format_files = vec![epub_path];
    let book = lib.add_book(nb).await.expect("add book");

    let auth_db = Arc::new(AuthDb::open(&state_dir.join("auth.db")).await.expect("auth db"));
    let state = AppState::new(lib, "Security Test")
        .with_state_dir(Some(state_dir))
        .with_auth_db(auth_db)
        .with_auth_required(true);
    let router = build_router(state);

    let (st, _hdrs, body) = send(
        &router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "secadmin", "password": "admin-password-1234" }),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let admin_json: Value = serde_json::from_slice(&body).expect("json");
    let admin_token = admin_json["token"].as_str().expect("admin token").to_string();

    let (st, member_hdrs, body) = send(
        &router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({
                "username": "secmember",
                "password": "member-password-1234",
                "role": "member"
            }),
            Some(&format!("Bearer {admin_token}")),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let member_json: Value = serde_json::from_slice(&body).expect("json");
    let member_token = member_json["token"]
        .as_str()
        .expect("member token")
        .to_string();
    let member_cookie = extract_session_cookie(&member_hdrs);

    SecurityFixture {
        _tmp: tmp,
        router,
        book_id: book.id,
        admin_token,
        member_token,
        member_cookie,
        other_lib_dir,
        voicebox_dir,
    }
}

#[tokio::test]
async fn global_security_headers_and_auth_no_store() {
    let fx = setup_fixture().await;

    let (st, hdrs, _) = send(
        &fx.router,
        Request::builder()
            .uri("/api/health")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        hdrs.get(header::X_FRAME_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("DENY")
    );
    assert_eq!(
        hdrs.get(header::REFERRER_POLICY)
            .and_then(|v| v.to_str().ok()),
        Some("no-referrer")
    );
    assert_eq!(
        hdrs.get("permissions-policy")
            .and_then(|v| v.to_str().ok()),
        Some("camera=(), geolocation=(), payment=()")
    );
    assert!(
        hdrs.get(header::CONTENT_SECURITY_POLICY).is_none(),
        "must not attach restrictive CSP globally"
    );

    let (st, login_hdrs, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/login",
            json!({ "username": "secadmin", "password": "wrong-password" }),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(
        login_hdrs
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );

    let (st, me_hdrs, _) = send(
        &fx.router,
        Request::builder()
            .uri("/api/auth/me")
            .header(header::AUTHORIZATION, format!("Bearer {}", fx.admin_token))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        me_hdrs
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
}

#[tokio::test]
async fn epub_svg_asset_preserves_sandbox_csp_and_nosniff() {
    let fx = setup_fixture().await;

    let (st, hdrs, _) = send(
        &fx.router,
        Request::builder()
            .uri(format!("/api/books/{}/assets/OEBPS/images/test.svg", fx.book_id))
            .header(header::AUTHORIZATION, format!("Bearer {}", fx.member_token))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok()),
        Some("sandbox; default-src 'none'")
    );
    assert_eq!(
        hdrs.get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        hdrs.get(header::X_FRAME_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("DENY")
    );
}

#[tokio::test]
async fn auth_rate_limiter_locks_after_threshold_and_resets_on_success() {
    let fx = setup_fixture().await;

    for i in 0..AUTH_RATE_LIMIT_MAX_FAILURES {
        let (st, _, _) = send(
            &fx.router,
            json_req(
                Method::POST,
                "/api/auth/login",
                json!({ "username": "secadmin", "password": format!("wrong-pass-{i}") }),
                None,
            ),
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "attempt {i}");
    }

    let (st, hdrs, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/login",
            json!({ "username": "SecAdmin", "password": "admin-password-1234" }),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    let retry_after = hdrs
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .expect("Retry-After integer header");
    assert!(retry_after >= 1);

    // Fresh server state: failures below threshold then success resets the counter.
    let fx2 = setup_fixture().await;
    for i in 0..(AUTH_RATE_LIMIT_MAX_FAILURES - 1) {
        let (st, _, _) = send(
            &fx2.router,
            json_req(
                Method::POST,
                "/api/auth/login",
                json!({ "username": "secadmin", "password": format!("wrong-pass-{i}") }),
                None,
            ),
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }

    let (st, _, _) = send(
        &fx2.router,
        json_req(
            Method::POST,
            "/api/auth/login",
            json!({ "username": "secadmin", "password": "admin-password-1234" }),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Counter was reset, so another failure returns 401 rather than 429.
    let (st, _, _) = send(
        &fx2.router,
        json_req(
            Method::POST,
            "/api/auth/login",
            json!({ "username": "secadmin", "password": "wrong-after-reset" }),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // OPDS Basic auth failures are also rate-limited.
    let bad_basic = format!("Basic {}", BASE64_STD.encode("secmember:bad-pass"));
    for _ in 0..AUTH_RATE_LIMIT_MAX_FAILURES {
        let (st, _, _) = send(
            &fx2.router,
            Request::builder()
                .uri("/opds")
                .header(header::AUTHORIZATION, &bad_basic)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }
    let (st, hdrs, _) = send(
        &fx2.router,
        Request::builder()
            .uri("/opds")
            .header(header::AUTHORIZATION, &bad_basic)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert!(hdrs.contains_key(header::RETRY_AFTER));
}

#[tokio::test]
async fn register_rejects_short_password() {
    let tmp = TempDir::new().expect("tempdir");
    let lib = Library::create(tmp.path().join("lib")).await.expect("create lib");
    let auth_db = Arc::new(AuthDb::open(&tmp.path().join("auth.db")).await.expect("auth db"));
    let router = build_router(
        AppState::new(lib, "Short Pw Test")
            .with_auth_db(auth_db)
            .with_auth_required(true),
    );

    let (st, _, body) = send(
        &router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "shorty", "password": "short" }),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let err_json: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(err_json["error"], "password must be at least 8 characters");
}

#[tokio::test]
async fn csrf_origin_guard_enforces_same_origin_for_cookie_mutations() {
    let fx = setup_fixture().await;

    // Cross-site Origin on cookie-authenticated POST, PUT, DELETE is rejected with 403.
    for (method, uri, body) in [
        (
            Method::POST,
            format!("/api/books/{}/annotations", fx.book_id),
            json!({ "chapter_index": 0, "start_offset": 0, "end_offset": 5, "quote": "hi" }),
        ),
        (
            Method::PUT,
            "/api/sync/position/some-uuid".to_string(),
            json!({
                "edition": "epub",
                "recording_sha256": "",
                "source_anchor": "c1#0",
                "offset_ms": 0
            }),
        ),
        (
            Method::DELETE,
            format!("/api/books/{}/annotations/9999", fx.book_id),
            json!({}),
        ),
    ] {
        let req = Request::builder()
            .method(method.clone())
            .uri(&uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, &fx.member_cookie)
            .header(header::HOST, "library.local:8787")
            .header(header::ORIGIN, "https://evil.example")
            .body(Body::from(body.to_string()))
            .unwrap();
        let (st, _, resp_body) = send(&fx.router, req).await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "expected 403 CSRF block on {method} {uri}, got {st}: {}",
            String::from_utf8_lossy(&resp_body)
        );
    }

    // Same-origin Host match is allowed.
    let same_origin_req = Request::builder()
        .method(Method::PUT)
        .uri("/api/sync/position/csrf-same-origin")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, &fx.member_cookie)
        .header(header::HOST, "library.local:8787")
        .header(header::ORIGIN, "https://library.local:8787")
        .body(Body::from(
            json!({
                "edition": "epub",
                "recording_sha256": "",
                "source_anchor": "c1#0",
                "offset_ms": 100
            })
            .to_string(),
        ))
        .unwrap();
    let (st, _, _) = send(&fx.router, same_origin_req).await;
    assert_eq!(st, StatusCode::OK);

    // Trusted desktop/loopback origins are allowed.
    for origin in ["tauri://localhost", "http://127.0.0.1:8787"] {
        let req = Request::builder()
            .method(Method::PUT)
            .uri("/api/sync/position/csrf-desktop")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, &fx.member_cookie)
            .header(header::HOST, "library.local:8787")
            .header(header::ORIGIN, origin)
            .body(Body::from(
                json!({
                    "edition": "epub",
                    "recording_sha256": "",
                    "source_anchor": "c1#0",
                    "offset_ms": 100
                })
                .to_string(),
            ))
            .unwrap();
        let (st, _, _) = send(&fx.router, req).await;
        assert_eq!(st, StatusCode::OK, "origin {origin} should be allowed");
    }

    // Absent Origin is allowed (native/curl clients).
    let no_origin_req = Request::builder()
        .method(Method::PUT)
        .uri("/api/sync/position/csrf-no-origin")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, &fx.member_cookie)
        .body(Body::from(
            json!({
                "edition": "epub",
                "recording_sha256": "",
                "source_anchor": "c1#0",
                "offset_ms": 100
            })
            .to_string(),
        ))
        .unwrap();
    let (st, _, _) = send(&fx.router, no_origin_req).await;
    assert_eq!(st, StatusCode::OK);

    // Authorization: Bearer bypasses CSRF check even with cross-site Origin.
    let bearer_req = Request::builder()
        .method(Method::PUT)
        .uri("/api/sync/position/csrf-bearer")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {}", fx.member_token))
        .header(header::COOKIE, &fx.member_cookie)
        .header(header::ORIGIN, "https://evil.example")
        .body(Body::from(
            json!({
                "edition": "epub",
                "recording_sha256": "",
                "source_anchor": "c1#0",
                "offset_ms": 100
            })
            .to_string(),
        ))
        .unwrap();
    let (st, _, _) = send(&fx.router, bearer_req).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn member_role_receives_403_on_privileged_routes() {
    let fx = setup_fixture().await;
    let member_auth = format!("Bearer {}", fx.member_token);

    let cases: Vec<(Method, &str, Option<Value>)> = vec![
        (
            Method::PUT,
            "/api/ai/config",
            Some(json!({
                "ollama_url": "http://127.0.0.1:11434",
                "voicebox_data_dir": fx.voicebox_dir.to_string_lossy().into_owned()
            })),
        ),
        (
            Method::POST,
            "/api/ai/models/k2-fsa%2FOmniVoice/download",
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/libraries/switch",
            Some(json!({ "path": fx.other_lib_dir.to_string_lossy().into_owned() })),
        ),
        (Method::GET, "/api/migrate/discover", None),
        (
            Method::POST,
            "/api/migrate/plan",
            Some(json!({
                "source": fx.other_lib_dir.to_string_lossy().into_owned(),
                "target": fx.voicebox_dir.to_string_lossy().into_owned()
            })),
        ),
        (
            Method::POST,
            "/api/library/backup/create",
            Some(json!({})),
        ),
        (Method::GET, "/api/library/backup/download", None),
    ];

    for (method, uri, body) in cases {
        let req = match body {
            Some(v) => json_req(method.clone(), uri, v, Some(&member_auth)),
            None => Request::builder()
                .method(method.clone())
                .uri(uri)
                .header(header::AUTHORIZATION, &member_auth)
                .body(Body::empty())
                .unwrap(),
        };
        let (st, _, _) = send(&fx.router, req).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{method} {uri} must return 403");
    }
}

#[test]
fn outbound_url_validation_blocks_schemes_and_metadata_allows_lan() {
    for blocked in [
        "file:///etc/passwd",
        "ftp://example.com/file",
        "http://169.254.169.254/latest/meta-data/",
        "http://[::ffff:169.254.169.254]/latest/meta-data/",
        "http://metadata.google.internal/computeMetadata/v1/",
        "http://metadata.goog/computeMetadata/v1/",
        "http://[fd00:ec2::254]/latest/meta-data/",
    ] {
        assert!(
            validate_outbound_url(blocked).is_err(),
            "expected URL to be rejected: {blocked}"
        );
    }

    for allowed in [
        "http://127.0.0.1:32400",
        "http://192.168.1.10:8096",
        "https://books.example.com/api",
    ] {
        assert!(
            validate_outbound_url(allowed).is_ok(),
            "expected URL to be allowed: {allowed}"
        );
    }

    assert!(ensure_bounded_size(1024, MAX_OUTBOUND_RESPONSE_BYTES).is_ok());
    assert!(ensure_bounded_size(MAX_OUTBOUND_RESPONSE_BYTES + 1, MAX_OUTBOUND_RESPONSE_BYTES).is_err());
}

#[tokio::test]
async fn malformed_and_alg_none_jwt_rejected_with_401() {
    let fx = setup_fixture().await;

    let alg_none_header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let alg_none_payload = URL_SAFE_NO_PAD.encode(
        r#"{"sub":1,"username":"secadmin","role":"admin","jti":"x","iat":1,"exp":4102444800}"#,
    );
    let alg_none_tok = format!("{alg_none_header}.{alg_none_payload}.");

    for bad_token in ["not-a-jwt", "a.b.c", alg_none_tok.as_str()] {
        let (st, _, _) = send(
            &fx.router,
            Request::builder()
                .uri("/api/auth/me")
                .header(header::AUTHORIZATION, format!("Bearer {bad_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "token {bad_token} must fail with 401");
    }
}
