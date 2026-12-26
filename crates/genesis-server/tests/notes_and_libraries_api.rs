#![deny(warnings)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use genesis_db::{Library, NewBook};
use genesis_server::auth_db::AuthDb;
use genesis_server::{AppState, build_router};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

async fn json_request(
    app: &axum::Router,
    method: Method,
    uri: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    let req = if let Some(val) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(val.to_string()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

#[tokio::test]
async fn category_notes_crud_and_search_api() {
    let tmp = TempDir::new().unwrap();
    let lib = Library::create(tmp.path().join("lib")).await.unwrap();
    let app = build_router(AppState::new(lib, "Notes Test"));

    // Empty initially
    let (st, list) = json_request(&app, Method::GET, "/api/notes", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["total"], 0);

    // Missing note -> 404
    let (st, _) = json_request(
        &app,
        Method::GET,
        "/api/notes/authors/Frank%20Herbert",
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // PUT note (create)
    let (st, saved) = json_request(
        &app,
        Method::PUT,
        "/api/notes/authors/Frank%20Herbert",
        None,
        Some(json!({ "doc": "<p>Author of <strong>Dune</strong> and Arrakis.</p>" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp: {saved}");
    assert_eq!(saved["category"], "authors");
    assert_eq!(saved["item"], "Frank Herbert");
    assert_eq!(saved["searchable_text"], "Author of Dune and Arrakis.");

    // GET single note
    let (st, fetched) = json_request(
        &app,
        Method::GET,
        "/api/notes/authors/Frank%20Herbert",
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(fetched["item"], "Frank Herbert");

    // GET list filtered by category & search query
    let (st, hits) = json_request(
        &app,
        Method::GET,
        "/api/notes?category=authors&q=Arrakis",
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hits["total"], 1);

    let (st, miss) = json_request(
        &app,
        Method::GET,
        "/api/notes?category=tags&q=Arrakis",
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(miss["total"], 0);

    // DELETE note
    let (st, del) = json_request(
        &app,
        Method::DELETE,
        "/api/notes/authors/Frank%20Herbert",
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del["deleted"], true);

    let (st, list_after) = json_request(&app, Method::GET, "/api/notes", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_after["total"], 0);
}

#[tokio::test]
async fn multi_library_switcher_validates_switches_and_creates() {
    let tmp = TempDir::new().unwrap();
    let lib1_dir = tmp.path().join("lib-one");
    let lib2_dir = tmp.path().join("lib-two");
    let lib3_dir = tmp.path().join("lib-three");
    let state_dir = tmp.path().join("state");

    let lib1 = Library::create(&lib1_dir).await.unwrap();
    lib1.add_book(NewBook::new("Book In One")).await.unwrap();
    let lib2 = Library::create(&lib2_dir).await.unwrap();
    lib2.add_book(NewBook::new("Book In Two")).await.unwrap();

    let state = AppState::new(lib1, "Multi Lib").with_state_dir(Some(state_dir.clone()));
    let app = build_router(state);

    // Initial GET /api/libraries
    let (st, libs) = json_request(&app, Method::GET, "/api/libraries", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(libs["active"]["name"], "lib-one");
    assert_eq!(libs["libraries"].as_array().unwrap().len(), 1);

    // Reject relative path and traversal
    let (st, _) = json_request(
        &app,
        Method::POST,
        "/api/libraries/switch",
        None,
        Some(json!({ "path": "relative/lib" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = json_request(
        &app,
        Method::POST,
        "/api/libraries/switch",
        None,
        Some(json!({ "path": format!("{}/../lib-two", lib1_dir.display()) })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Reject missing library without create=true
    let (st, _) = json_request(
        &app,
        Method::POST,
        "/api/libraries/switch",
        None,
        Some(json!({ "path": lib3_dir.to_str().unwrap(), "create": false })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Switch to existing lib-two -> /api/books reflects Book In Two
    let (st, switched) = json_request(
        &app,
        Method::POST,
        "/api/libraries/switch",
        None,
        Some(json!({ "path": lib2_dir.to_str().unwrap() })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp: {switched}");
    assert_eq!(switched["active"]["name"], "lib-two");
    assert_eq!(switched["libraries"].as_array().unwrap().len(), 2);

    let (st, books) = json_request(&app, Method::GET, "/api/books", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(books["total"], 1);
    assert_eq!(books["books"][0]["title"], "Book In Two");

    // Switch with create=true creates lib-three and persists libraries.json
    let (st, created) = json_request(
        &app,
        Method::POST,
        "/api/libraries/switch",
        None,
        Some(json!({ "path": lib3_dir.to_str().unwrap(), "create": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp: {created}");
    assert_eq!(created["active"]["name"], "lib-three");
    assert!(lib3_dir.join("metadata.db").is_file());
    assert!(state_dir.join("libraries.json").is_file());

    let (st, books3) = json_request(&app, Method::GET, "/api/books", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(books3["total"], 0);
}

#[tokio::test]
async fn notes_and_library_switch_require_admin_when_auth_enabled() {
    let tmp = TempDir::new().unwrap();
    let lib = Library::create(tmp.path().join("lib")).await.unwrap();
    let auth_db = Arc::new(AuthDb::open(&tmp.path().join("auth.db")).await.unwrap());
    let state = AppState::new(lib, "Auth Lib")
        .with_auth_db(auth_db)
        .with_auth_required(true);
    let app = build_router(state);

    let (st, admin_reg) = json_request(
        &app,
        Method::POST,
        "/api/auth/register",
        None,
        Some(json!({ "username": "admin", "password": "pw1-test-1234" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let admin_tok = admin_reg["token"].as_str().unwrap().to_string();

    let (st, member_reg) = json_request(
        &app,
        Method::POST,
        "/api/auth/register",
        Some(&admin_tok),
        Some(json!({ "username": "reader", "password": "pw2-test-1234", "role": "member" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let member_tok = member_reg["token"].as_str().unwrap().to_string();

    let (st, _) = json_request(
        &app,
        Method::PUT,
        "/api/notes/tags/Sci-Fi",
        Some(&member_tok),
        Some(json!({ "doc": "Blocked" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = json_request(
        &app,
        Method::POST,
        "/api/libraries/switch",
        Some(&member_tok),
        Some(json!({ "path": tmp.path().join("other").to_str().unwrap(), "create": true })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, saved) = json_request(
        &app,
        Method::PUT,
        "/api/notes/tags/Sci-Fi",
        Some(&admin_tok),
        Some(json!({ "doc": "Allowed" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(saved["doc"], "Allowed");
}
