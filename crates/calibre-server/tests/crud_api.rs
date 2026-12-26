#![deny(warnings)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use calibre_db::{CustomColumnValue, Library};
use calibre_formats::{Block, BlockKind, Chapter, Document, write_epub_bytes};
use calibre_server::auth_db::AuthDb;
use calibre_server::{AppState, build_router};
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
async fn crud_trash_restore_bulk_convert_polish_lifecycle() {
    let tmp = TempDir::new().unwrap();
    let lib = Library::create(tmp.path().join("lib")).await.unwrap();
    lib.create_custom_column("shelf", "Shelf", "text", false, None)
        .await
        .unwrap();

    let state = AppState::new(lib, "Test Library");
    let lib_ref = state.library.clone();
    let app = build_router(state);

    // 1. POST /api/books (text book)
    let (st, book1) = json_request(
        &app,
        Method::POST,
        "/api/books",
        None,
        Some(json!({
            "title": "Alpha",
            "authors": ["Ada Lovelace"],
            "tags": ["Math"],
            "format": "TXT",
            "content_text": "Chapter One\n\n\"Hello -- world...\" extraordinarily long text.",
            "custom_columns": { "shelf": { "type": "text", "value": "A1" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "resp: {book1}");
    let id1 = book1["id"].as_i64().unwrap();
    assert_eq!(book1["title"], "Alpha");
    assert_eq!(book1["formats"][0]["format"], "TXT");

    // 2. POST /api/books (EPUB upload for polish)
    let doc = Document::new(
        "Beta Book",
        "epub",
        vec![Chapter::from_blocks(
            "Chapter 1",
            vec![Block::new(
                "p1",
                BlockKind::Paragraph,
                "ch1#p1",
                "\"Straight -- quotes...\" and internationalization.",
            )],
        )],
    );
    let epub_bytes = write_epub_bytes(&doc).unwrap();
    let (st, book2) = json_request(
        &app,
        Method::POST,
        "/api/books",
        None,
        Some(json!({
            "format": "EPUB",
            "content_base64": BASE64_STD.encode(&epub_bytes)
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "resp: {book2}");
    let id2 = book2["id"].as_i64().unwrap();
    assert_eq!(book2["title"], "Beta Book");

    // 3. PUT /api/books/{id} (metadata + custom column)
    let (st, updated) = json_request(
        &app,
        Method::PUT,
        &format!("/api/books/{id1}"),
        None,
        Some(json!({
            "title": "Alpha Revised",
            "rating": 8,
            "custom_columns": { "shelf": { "type": "text", "value": "B2" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp: {updated}");
    assert_eq!(updated["title"], "Alpha Revised");
    assert_eq!(updated["rating"], 8);
    assert_eq!(
        lib_ref.get_custom_values("shelf").await.unwrap().get(&id1),
        Some(&CustomColumnValue::Text("B2".into()))
    );

    // 4. POST /api/books/bulk-edit
    let (st, bulk) = json_request(
        &app,
        Method::POST,
        "/api/books/bulk-edit",
        None,
        Some(json!({
            "book_ids": [id1, id2],
            "add_tags": ["Tier2"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp: {bulk}");
    assert_eq!(bulk["updated"], 2);

    // 5. POST /api/books/{id}/convert (TXT -> EPUB and EPUB -> HTML)
    let (st, conv) = json_request(
        &app,
        Method::POST,
        &format!("/api/books/{id1}/convert"),
        None,
        Some(json!({
            "source_format": "TXT",
            "target_format": "EPUB",
            "options": { "smarten_punctuation": true }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp: {conv}");
    assert_eq!(conv["target_format"], "EPUB");
    assert!(conv["size_bytes"].as_u64().unwrap() > 100);

    // 6. POST /api/books/{id}/polish
    let (st, pol) = json_request(
        &app,
        Method::POST,
        &format!("/api/books/{id2}/polish"),
        None,
        Some(json!({
            "smarten_punctuation": true,
            "insert_jacket": true,
            "add_soft_hyphens": true,
            "upgrade_epub3": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp: {pol}");
    assert_eq!(pol["report"]["jacket_inserted"], true);
    assert_eq!(pol["report"]["smartened_files"], 1);

    // 7. DELETE /api/books/{id} -> GET /api/trash -> POST /api/books/{id}/restore
    let (st, trashed) = json_request(
        &app,
        Method::DELETE,
        &format!("/api/books/{id1}"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp: {trashed}");
    assert_eq!(trashed["id"], id1);

    let (st, trash_list) = json_request(&app, Method::GET, "/api/trash", None, None).await;
    assert_eq!(st, StatusCode::OK, "resp: {trash_list}");
    assert_eq!(trash_list["total"], 1);

    let (st, restored) = json_request(
        &app,
        Method::POST,
        &format!("/api/books/{id1}/restore"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp: {restored}");
    assert_eq!(restored["id"], id1);
    assert_eq!(restored["title"], "Alpha Revised");
}

#[tokio::test]
async fn mutating_endpoints_enforce_admin_role_when_auth_enabled() {
    let tmp = TempDir::new().unwrap();
    let lib = Library::create(tmp.path().join("lib")).await.unwrap();
    let auth_db = Arc::new(AuthDb::open(&tmp.path().join("auth.db")).await.unwrap());
    let state = AppState::new(lib, "Auth Library")
        .with_auth_db(auth_db)
        .with_auth_required(true);
    let app = build_router(state);

    // Unauthenticated POST /api/books -> 401
    let (st, _) = json_request(
        &app,
        Method::POST,
        "/api/books",
        None,
        Some(json!({ "title": "Nope" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Register first user (admin)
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

    // Register second user (member)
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

    // Member cannot create book or inspect trash -> 403
    let (st, _) = json_request(
        &app,
        Method::POST,
        "/api/books",
        Some(&member_tok),
        Some(json!({ "title": "Forbidden" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_request(&app, Method::GET, "/api/trash", Some(&member_tok), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Admin can create book -> 201
    let (st, created) = json_request(
        &app,
        Method::POST,
        "/api/books",
        Some(&admin_tok),
        Some(json!({ "title": "Allowed" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(created["title"], "Allowed");
}
