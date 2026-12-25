#![deny(warnings)]
//! Integration tests for `/api/migrate/*` and `/api/library/backup/*`.

use std::fs;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use calibre_db::{Library, NewBook};
use calibre_server::auth_db::AuthDb;
use calibre_server::{AppState, build_router};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt as _;

async fn send(router: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let resp = router.clone().oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, headers, bytes.to_vec())
}

async fn setup_authed_router(dir: &TempDir) -> (Router, String, std::path::PathBuf, std::path::PathBuf) {
    let lib_dir = dir.path().join("lib");
    let state_dir = dir.path().join("state");
    let src_dir = dir.path().join("src");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(state_dir.join("user_voices").join("v1")).unwrap();
    fs::write(
        state_dir.join("user_voices").join("v1").join("composite.wav"),
        b"RIFF\x24\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\xc0\x5d\x00\x00\x80\xbb\x00\x00\x02\x00\x10\x00data\x00\x00\x00\x00",
    )
    .unwrap();
    fs::write(state_dir.join("preferences.json"), b"{\"theme\":\"eternal_page\"}").unwrap();
    fs::write(state_dir.join("jwt.key"), b"do-not-back-me-up").unwrap();

    let book_file = src_dir.join("amphoreus.txt");
    fs::write(&book_file, "As I've Written: memory survives in ink.").unwrap();

    let lib = Library::create(&lib_dir).await.unwrap();
    let mut nb = NewBook::new("Genesis Chronicle");
    nb.authors = vec!["Cyrene".to_string()];
    nb.tags = vec!["amphoreus".to_string(), "archive".to_string()];
    nb.format_files = vec![book_file];
    lib.add_book(nb).await.unwrap();

    let auth_db = Arc::new(AuthDb::open(&state_dir.join("auth.db")).await.unwrap());
    let state = AppState::new(lib, "Genesis: As I've Written")
        .with_state_dir(Some(state_dir.clone()))
        .with_auth_db(auth_db)
        .with_auth_required(true);
    let router = build_router(state);

    let (status, _, body) = send(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/auth/register")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "username": "archivist", "password": "pw-strong-12345" }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let val: Value = serde_json::from_slice(&body).unwrap();
    let token = val["token"].as_str().unwrap().to_string();

    (router, format!("Bearer {token}"), lib_dir, state_dir)
}

#[tokio::test]
async fn backup_and_migrate_routes_require_auth() {
    let dir = TempDir::new().unwrap();
    let (router, _bearer, _, _) = setup_authed_router(&dir).await;

    for (method, uri) in [
        (Method::GET, "/api/migrate/discover"),
        (Method::POST, "/api/migrate/plan"),
        (Method::POST, "/api/migrate/execute"),
        (Method::POST, "/api/library/backup/create"),
        (Method::GET, "/api/library/backup/download"),
        (Method::POST, "/api/library/backup/inspect"),
        (Method::POST, "/api/library/backup/verify"),
        (Method::POST, "/api/library/backup/restore"),
    ] {
        let (status, _, _) = send(
            &router,
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri} must require auth");
    }
}

#[tokio::test]
async fn backup_create_download_inspect_verify_and_restore_roundtrip() {
    let dir = TempDir::new().unwrap();
    let (router, bearer, _lib_dir, _state_dir) = setup_authed_router(&dir).await;

    // 1. Create backup using default safe path under state_dir/backups/
    let (status, _, body) = send(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/library/backup/create")
            .header(header::AUTHORIZATION, &bearer)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "include_state": true,
                    "include_voices": true,
                    "notes": "API roundtrip test"
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let created: Value = serde_json::from_slice(&body).unwrap();
    let backup_path = created["backup_path"].as_str().unwrap().to_string();
    assert!(backup_path.contains("genesis-backup-"));
    assert!(backup_path.ends_with(".calibre-backup.db"));
    assert_eq!(created["summary"]["book_count"], 1);
    assert_eq!(created["summary"]["includes_state"], true);
    assert_eq!(created["summary"]["includes_voices"], true);

    // 2. Download fresh backup and verify SQLite magic bytes + headers
    let (status, headers, dl_bytes) = send(
        &router,
        Request::builder()
            .method(Method::GET)
            .uri("/api/library/backup/download")
            .header(header::AUTHORIZATION, &bearer)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/vnd.sqlite3")
    );
    assert_eq!(
        headers
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"genesis-library-full-backup.calibre-backup.db\"")
    );
    assert!(
        dl_bytes.starts_with(b"SQLite format 3\0"),
        "downloaded backup must be a valid SQLite database"
    );

    // 3. Inspect backup
    let (status, _, body) = send(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/library/backup/inspect")
            .header(header::AUTHORIZATION, &bearer)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "backup_path": backup_path }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let summary: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(summary["book_count"], 1);
    assert_eq!(summary["notes"], "API roundtrip test");

    // 4. Verify backup
    let (status, _, body) = send(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/library/backup/verify")
            .header(header::AUTHORIZATION, &bearer)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "backup_path": backup_path }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let verification: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(verification["ok"], true);
    assert_eq!(verification["integrity_ok"], true);
    assert_eq!(verification["manifest_ok"], true);

    // 5. Restore into fresh library + state directories
    let restored_lib = dir.path().join("restored_lib");
    let restored_state = dir.path().join("restored_state");
    let (status, _, body) = send(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/library/backup/restore")
            .header(header::AUTHORIZATION, &bearer)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "backup_path": backup_path,
                    "target_library_dir": restored_lib,
                    "target_state_dir": restored_state,
                    "overwrite": false
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let restored: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(restored["verified_book_count"], 1);
    assert!(restored_lib.join("metadata.db").is_file());
    assert!(restored_state.join("preferences.json").is_file());
    assert!(restored_state.join("user_voices/v1/composite.wav").is_file());
    assert!(
        !restored_state.join("jwt.key").exists(),
        "secret files must be excluded from backups"
    );
}

#[tokio::test]
async fn migrate_discover_plan_and_execute_both_modes() {
    let dir = TempDir::new().unwrap();
    let (router, bearer, lib_dir, _state_dir) = setup_authed_router(&dir).await;

    // Mock Python Calibre config pointing to lib_dir
    let fake_home = dir.path().join("fake_home");
    let cfg_dir = fake_home.join(".config").join("calibre");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(
        cfg_dir.join("global.py.json"),
        json!({ "library_path": lib_dir }).to_string(),
    )
    .unwrap();

    // 1. Discover
    let uri = format!(
        "/api/migrate/discover?home={}",
        percent_encoding::utf8_percent_encode(
            fake_home.to_string_lossy().as_ref(),
            percent_encoding::NON_ALPHANUMERIC
        )
    );
    let (status, _, body) = send(
        &router,
        Request::builder()
            .method(Method::GET)
            .uri(&uri)
            .header(header::AUTHORIZATION, &bearer)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let disc: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(disc["libraries"].as_array().unwrap().len(), 1);
    assert_eq!(disc["libraries"][0]["book_count"], 1);

    // 2. Plan
    let target_copy = dir.path().join("migrated_copy");
    let (status, _, body) = send(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/migrate/plan")
            .header(header::AUTHORIZATION, &bearer)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "source": lib_dir, "target": target_copy }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let plan: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(plan["book_count"], 1);
    assert_eq!(plan["integrity_ok"], true);
    assert!(!target_copy.exists());

    // 3. Execute safe_copy_migrate
    let (status, _, body) = send(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/migrate/execute")
            .header(header::AUTHORIZATION, &bearer)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "source": lib_dir,
                    "target": target_copy,
                    "mode": "safe_copy_migrate"
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let exec_copy: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(exec_copy["mode"], "safe_copy_migrate");
    assert_eq!(exec_copy["verified_book_count"], 1);
    assert!(target_copy.join("metadata.db").is_file());

    // 4. Execute in_place_with_backup
    let backup_dir = dir.path().join("inplace_backups");
    let (status, _, body) = send(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/migrate/execute")
            .header(header::AUTHORIZATION, &bearer)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "source": lib_dir,
                    "target": lib_dir,
                    "mode": "in_place_with_backup",
                    "backup_dir": backup_dir
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let exec_inplace: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(exec_inplace["mode"], "in_place_with_backup");
    assert_eq!(exec_inplace["verified_book_count"], 1);
    assert!(exec_inplace["backup_path"].as_str().unwrap().ends_with(".calibre-backup.db"));
}
