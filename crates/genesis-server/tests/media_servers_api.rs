#![deny(warnings)]
//! Integration tests for `/api/media-servers` CRUD, token masking, 401 auth guard,
//! mock Jellyfin/Audiobookshelf/Plex probe + sync, and NFO export.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{get, post};
use axum::Json;
use genesis_db::{Library, NewBook};
use genesis_server::{AppState, build_router};
use genesis_server::auth_db::AuthDb;
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt as _;

async fn send(
    router: &Router,
    req: Request<Body>,
) -> (StatusCode, Vec<u8>) {
    let resp = router.clone().oneshot(req).await.expect("router oneshot");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    (status, bytes.to_vec())
}

fn json_req(method: Method, uri: &str, body: Value, auth: Option<&str>) -> Request<Body> {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(a) = auth {
        b = b.header(header::AUTHORIZATION, a);
    }
    b.body(Body::from(body.to_string())).unwrap()
}

async fn setup_fixture() -> (TempDir, Router, String) {
    let dir = TempDir::new().unwrap();
    let lib_dir = dir.path().join("lib");
    let state_dir = dir.path().join("state");
    let lib = Library::create(&lib_dir).await.unwrap();
    let mut b = NewBook::new("Dune");
    b.authors = vec!["Frank Herbert".to_string()];
    b.identifiers.insert("isbn".to_string(), "9780441172719".to_string());
    b.tags = vec!["Sci-Fi".to_string()];
    lib.add_book(b).await.unwrap();
    let auth_db = Arc::new(AuthDb::open(&state_dir.join("auth.db")).await.unwrap());
    let state = AppState::new(lib, "Media Test Lib")
        .with_state_dir(Some(state_dir))
        .with_auth_db(auth_db)
        .with_auth_required(true);
    let router = build_router(state);

    let (status, body) = send(
        &router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "alice", "password": "secret-password-123" }),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let token = serde_json::from_slice::<Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    (dir, router, format!("Bearer {token}"))
}

async fn spawn_mock_jellyfin() -> String {
    let app = Router::new()
        .route(
            "/System/Info",
            get(|| async {
                Json(json!({
                    "ServerName": "MockJellyfin",
                    "Version": "10.10.0"
                }))
            }),
        )
        .route(
            "/Users/{uid}/Views",
            get(|| async {
                Json(json!({
                    "Items": [
                        { "Id": "lib-books", "Name": "Books", "CollectionType": "books" }
                    ]
                }))
            }),
        )
        .route(
            "/Users/{uid}/Items",
            get(|| async {
                Json(json!({
                    "Items": [
                        {
                            "Id": "jf-1",
                            "Name": "Dune",
                            "Type": "Book",
                            "Artists": ["Frank Herbert"],
                            "ProviderIds": { "Isbn": "9780441172719" },
                            "RunTimeTicks": 10_000_000_000_i64,
                            "UserData": {
                                "PlaybackPositionTicks": 2_500_000_000_i64,
                                "Played": false,
                                "LastPlayedDate": "2026-12-01T12:00:00Z"
                            }
                        }
                    ]
                }))
            }),
        )
        .route(
            "/Sessions/Playing/Progress",
            post(|| async { StatusCode::NO_CONTENT }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn media_servers_auth_guard_and_token_masking() {
    let (_dir, router, auth) = setup_fixture().await;

    // 401 without auth
    let (status, _) = send(
        &router,
        Request::builder()
            .uri("/api/media-servers")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Create with secret token — response must mask token!
    let secret = "jf_super_secret_token_9876";
    let (status, body) = send(
        &router,
        json_req(
            Method::POST,
            "/api/media-servers",
            json!({
                "name": "Home Jellyfin",
                "kind": "jellyfin",
                "base_url": "http://127.0.0.1:8096",
                "api_token": secret,
                "user_id": "u-1",
                "sync_direction": "two_way"
            }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let raw_text = String::from_utf8_lossy(&body);
    assert!(!raw_text.contains(secret), "raw token leaked on POST!");
    let created: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(created["server"]["has_token"], true);
    assert!(created["server"]["api_token_preview"].as_str().unwrap().ends_with("9876"));
    let id = created["server"]["id"].as_str().unwrap().to_string();

    // GET must also mask token
    let (status, body) = send(
        &router,
        Request::builder()
            .uri("/api/media-servers")
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let list_text = String::from_utf8_lossy(&body);
    assert!(!list_text.contains(secret), "raw token leaked on GET!");
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["servers"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // DELETE removes server
    let (status, body) = send(
        &router,
        Request::builder()
            .method(Method::DELETE)
            .uri(format!("/api/media-servers/{id}"))
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["deleted"], true);
}

#[tokio::test]
async fn media_servers_probe_items_sync_and_nfo_export() {
    let (dir, router, auth) = setup_fixture().await;
    let mock_url = spawn_mock_jellyfin().await;

    let (status, body) = send(
        &router,
        json_req(
            Method::POST,
            "/api/media-servers",
            json!({
                "name": "Mock JF",
                "kind": "jellyfin",
                "base_url": mock_url,
                "api_token": "tok_mock_1234",
                "user_id": "u-1",
                "sync_direction": "two_way"
            }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = serde_json::from_slice::<Value>(&body).unwrap()["server"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Probe
    let (status, body) = send(
        &router,
        json_req(Method::POST, &format!("/api/media-servers/{id}/test"), json!({}), Some(&auth)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let probe: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(probe["ok"], true);
    assert_eq!(probe["server_name"], "MockJellyfin");

    // Items
    let (status, body) = send(
        &router,
        Request::builder()
            .uri(format!("/api/media-servers/{id}/items"))
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let items_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(items_json["items"].as_array().unwrap().len(), 1);
    assert_eq!(items_json["items"][0]["title"], "Dune");

    // Sync
    let (status, body) = send(
        &router,
        json_req(
            Method::POST,
            &format!("/api/media-servers/{id}/sync"),
            json!({ "direction": "two_way" }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let report: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(report["matched"], 1);
    assert_eq!(report["pulled"], 1);

    // Export NFO
    let export_dir = dir.path().join("nfo_out");
    let (status, body) = send(
        &router,
        json_req(
            Method::POST,
            &format!("/api/media-servers/{id}/export-nfo"),
            json!({ "out_dir": export_dir.to_string_lossy() }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let exp: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(exp["exported_books"], 1);
    assert!(export_dir.join("Frank Herbert").join("Dune").join("book.nfo").is_file());
}
