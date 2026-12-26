#![deny(warnings)]

use std::fs;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use calibre_db::{Library, NewBook};
use calibre_formats::{
    Block, BlockKind, Chapter, Document, inspect_epub_entries, read_epub_entry, write_epub_bytes,
};
use calibre_server::auth::SESSION_COOKIE_NAME;
use calibre_server::auth_db::AuthDb;
use calibre_server::{AppState, build_router};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

async fn raw_request(
    app: &axum::Router,
    method: Method,
    uri: &str,
    bearer: Option<&str>,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, format!("{SESSION_COOKIE_NAME}={c}"));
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
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, headers, bytes)
}

async fn json_request(
    app: &axum::Router,
    method: Method,
    uri: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (status, _, bytes) = raw_request(app, method, uri, bearer, None, body).await;
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

struct TestServer {
    _tmp: TempDir,
    app: axum::Router,
    lib: Arc<Library>,
    admin_tok: String,
    member_tok: String,
}

impl TestServer {
    async fn new_auth_required() -> Self {
        let tmp = TempDir::new().unwrap();
        let lib = Library::create(tmp.path().join("lib")).await.unwrap();
        let auth_db = Arc::new(AuthDb::open(&tmp.path().join("auth.db")).await.unwrap());
        let state = AppState::new(lib, "Parity Test Library")
            .with_auth_db(auth_db)
            .with_auth_required(true);
        let lib_ref = state.library.clone();
        let app = build_router(state);

        let (st, admin_reg) = json_request(
            &app,
            Method::POST,
            "/api/auth/register",
            None,
            Some(json!({ "username": "admin", "password": "pw1-test-1234" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "admin register: {admin_reg}");
        let admin_tok = admin_reg["token"].as_str().unwrap().to_string();

        let (st, member_reg) = json_request(
            &app,
            Method::POST,
            "/api/auth/register",
            Some(&admin_tok),
            Some(json!({ "username": "reader", "password": "pw2-test-1234", "role": "member" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "member register: {member_reg}");
        let member_tok = member_reg["token"].as_str().unwrap().to_string();

        Self {
            _tmp: tmp,
            app,
            lib: lib_ref,
            admin_tok,
            member_tok,
        }
    }
}

fn make_sample_epub(title: &str, heading: &str, body_text: &str) -> Vec<u8> {
    let doc = Document::new(
        title,
        "epub",
        vec![Chapter::from_blocks(
            heading,
            vec![Block::new("p1", BlockKind::Paragraph, "ch1#p1", body_text)],
        )],
    );
    write_epub_bytes(&doc).expect("write_epub_bytes")
}

async fn upload_epub_book(srv: &TestServer, title: &str, body_text: &str) -> i64 {
    let epub_bytes = make_sample_epub(title, "Chapter 1", body_text);
    let (st, created) = json_request(
        &srv.app,
        Method::POST,
        "/api/books",
        Some(&srv.admin_tok),
        Some(json!({
            "title": title,
            "authors": ["Ada Lovelace"],
            "tags": ["Math"],
            "format": "EPUB",
            "content_base64": BASE64_STD.encode(&epub_bytes)
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "upload epub failed: {created}");
    created["id"].as_i64().unwrap()
}

#[tokio::test]
async fn all_14_parity_routes_require_auth() {
    let srv = TestServer::new_auth_required().await;

    let cases: Vec<(Method, &str, Option<Value>)> = vec![
        (Method::GET, "/api/library/tag-browser", None),
        (Method::GET, "/api/library/saved-searches", None),
        (
            Method::POST,
            "/api/library/saved-searches",
            Some(json!({ "name": "test", "query": "tag:a" })),
        ),
        (Method::DELETE, "/api/library/saved-searches/test", None),
        (
            Method::POST,
            "/api/library/tag-mapper",
            Some(json!({ "rules": [] })),
        ),
        (Method::GET, "/api/library/catalog?format=csv", None),
        (Method::POST, "/api/library/check", Some(json!({}))),
        (Method::GET, "/api/annotations", None),
        (Method::GET, "/api/books/1/similar", None),
        (Method::GET, "/api/library/random", None),
        (
            Method::POST,
            "/api/library/template-test",
            Some(json!({ "book_id": 1, "template": "{title}" })),
        ),
        (Method::GET, "/api/books/1/editor/files", None),
        (
            Method::GET,
            "/api/books/1/editor/file?path=META-INF/container.xml",
            None,
        ),
        (
            Method::PUT,
            "/api/books/1/editor/file",
            Some(json!({ "path": "OEBPS/ch1.xhtml", "content": "<html/>" })),
        ),
        (Method::POST, "/api/books/1/editor/check", Some(json!({}))),
    ];

    // 14 distinct handler endpoints (saved-searches GET/POST share path, editor/file GET/PUT share path)
    assert_eq!(cases.len(), 15);
    for (method, uri, body) in cases {
        let (st, _) = json_request(&srv.app, method.clone(), uri, None, body).await;
        assert_eq!(
            st,
            StatusCode::UNAUTHORIZED,
            "expected 401 unauthenticated for {method} {uri}, got {st}"
        );
    }

    // Confirm cookie-based auth also works on a parity endpoint.
    let (st, _, bytes) = raw_request(
        &srv.app,
        Method::GET,
        "/api/library/tag-browser",
        None,
        Some(&srv.admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let parsed: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(parsed["categories"].is_array());
}

#[tokio::test]
async fn tag_browser_returns_exact_counts_and_structure() {
    let srv = TestServer::new_auth_required().await;
    srv.lib
        .create_custom_column("shelf", "Shelf", "text", false, None)
        .await
        .unwrap();

    // Book 1: EPUB, Ada Lovelace, Sci-Fi + News, Dune series, Orbit, eng, rating 8
    let id1 = upload_epub_book(&srv, "Analytical Engines", "First EPUB text.").await;
    let (st, _) = json_request(
        &srv.app,
        Method::PUT,
        &format!("/api/books/{id1}"),
        Some(&srv.admin_tok),
        Some(json!({
            "authors": ["Ada Lovelace", "Charles Babbage"],
            "tags": ["Sci-Fi", "News"],
            "series": "Compute",
            "series_index": 1.0,
            "publisher": "Orbit",
            "languages": ["eng"],
            "rating": 8,
            "identifiers": { "isbn": "9780000000001" },
            "custom_columns": { "shelf": { "type": "text", "value": "A1" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Book 2: TXT, Ada Lovelace, Sci-Fi, Compute series, Tor, fra, rating 10
    let (st, b2) = json_request(
        &srv.app,
        Method::POST,
        "/api/books",
        Some(&srv.admin_tok),
        Some(json!({
            "title": "Notes on Engines",
            "authors": ["Ada Lovelace"],
            "tags": ["Sci-Fi", "History"],
            "series": "Compute",
            "series_index": 2.0,
            "publisher": "Tor",
            "languages": ["fra"],
            "rating": 10,
            "format": "TXT",
            "content_text": "Second book content.",
            "custom_columns": { "shelf": { "type": "text", "value": "A1" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "b2: {b2}");

    // Book 3: TXT, Grace Hopper, Compilers, Orbit, eng, rating 8
    let (st, b3) = json_request(
        &srv.app,
        Method::POST,
        "/api/books",
        Some(&srv.admin_tok),
        Some(json!({
            "title": "Compiler Design",
            "authors": ["Grace Hopper"],
            "tags": ["Compilers"],
            "publisher": "Orbit",
            "languages": ["eng"],
            "rating": 8,
            "format": "TXT",
            "content_text": "Third book content."
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "b3: {b3}");

    let (st, body) = json_request(
        &srv.app,
        Method::GET,
        "/api/library/tag-browser",
        Some(&srv.member_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "tag-browser: {body}");

    let cats = body["categories"].as_array().expect("categories array");
    let find_cat = |key: &str| -> &Value {
        cats.iter()
            .find(|c| c["key"] == key || c["id"] == key)
            .unwrap_or_else(|| panic!("missing category '{key}' in {body}"))
    };
    let item_count = |cat: &Value, val: &str| -> usize {
        let items = cat["items"].as_array().expect("items array");
        let item = items
            .iter()
            .find(|i| i["value"] == val)
            .unwrap_or_else(|| panic!("missing item '{val}' in {cat}"));
        // Verify TagBrowserItemDto fields expected by calibre-web
        assert!(item["name"].is_string(), "missing name in {item}");
        assert!(item["value"].is_string(), "missing value in {item}");
        assert!(item["count"].is_u64(), "missing count in {item}");
        assert!(
            item["search_query"].is_string(),
            "missing search_query in {item}"
        );
        item["count"].as_u64().unwrap() as usize
    };

    // Check TagBrowserCategoryDto fields expected by calibre-web
    for cat in cats {
        assert!(
            cat["key"].is_string() || cat["id"].is_string(),
            "category missing key/id: {cat}"
        );
        assert!(cat["label"].is_string(), "category missing label: {cat}");
        assert!(
            cat["is_custom"].is_boolean(),
            "category missing is_custom: {cat}"
        );
        assert!(cat["items"].is_array(), "category missing items: {cat}");
    }

    assert_eq!(item_count(find_cat("authors"), "Ada Lovelace"), 2);
    assert_eq!(item_count(find_cat("authors"), "Charles Babbage"), 1);
    assert_eq!(item_count(find_cat("authors"), "Grace Hopper"), 1);

    assert_eq!(item_count(find_cat("tags"), "Sci-Fi"), 2);
    assert_eq!(item_count(find_cat("tags"), "History"), 1);
    assert_eq!(item_count(find_cat("tags"), "Compilers"), 1);
    assert_eq!(item_count(find_cat("tags"), "News"), 1);

    assert_eq!(item_count(find_cat("series"), "Compute"), 2);

    assert_eq!(item_count(find_cat("formats"), "EPUB"), 1);
    assert_eq!(item_count(find_cat("formats"), "TXT"), 2);

    assert_eq!(item_count(find_cat("publisher"), "Orbit"), 2);
    assert_eq!(item_count(find_cat("publisher"), "Tor"), 1);

    assert_eq!(item_count(find_cat("languages"), "eng"), 2);
    assert_eq!(item_count(find_cat("languages"), "fra"), 1);

    assert_eq!(item_count(find_cat("rating"), "8"), 2);
    assert_eq!(item_count(find_cat("rating"), "10"), 1);

    assert_eq!(item_count(find_cat("identifiers"), "isbn"), 1);
    assert_eq!(item_count(find_cat("news"), "News"), 1);

    let shelf_cat = find_cat("#shelf");
    assert_eq!(shelf_cat["is_custom"], true);
    assert_eq!(item_count(shelf_cat, "A1"), 2);
}

#[tokio::test]
async fn saved_searches_crud_and_missing_404() {
    let srv = TestServer::new_auth_required().await;

    // Initially empty
    let (st, initial) = json_request(
        &srv.app,
        Method::GET,
        "/api/library/saved-searches",
        Some(&srv.admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "initial: {initial}");
    assert_eq!(initial["searches"], json!({}));

    // Blank name or query rejected with 400
    let (st, _) = json_request(
        &srv.app,
        Method::POST,
        "/api/library/saved-searches",
        Some(&srv.admin_tok),
        Some(json!({ "name": "   ", "query": "tag:a" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Create two saved searches (including space in name)
    let (st, created) = json_request(
        &srv.app,
        Method::POST,
        "/api/library/saved-searches",
        Some(&srv.admin_tok),
        Some(json!({ "name": "SciFi Favs", "query": "tag:\"Sci-Fi\"" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create: {created}");
    assert_eq!(created["name"], "SciFi Favs");
    assert_eq!(created["query"], "tag:\"Sci-Fi\"");

    let (st, _) = json_request(
        &srv.app,
        Method::POST,
        "/api/library/saved-searches",
        Some(&srv.admin_tok),
        Some(json!({ "name": "Unread", "query": "rating:=0" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Re-fetch list
    let (st, listed) = json_request(
        &srv.app,
        Method::GET,
        "/api/library/saved-searches",
        Some(&srv.member_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "list: {listed}");
    assert_eq!(listed["searches"]["SciFi Favs"], "tag:\"Sci-Fi\"");
    assert_eq!(listed["searches"]["Unread"], "rating:=0");

    // Delete percent-encoded name
    let (st, deleted) = json_request(
        &srv.app,
        Method::DELETE,
        "/api/library/saved-searches/SciFi%20Favs",
        Some(&srv.admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "delete: {deleted}");
    assert_eq!(deleted["deleted"], true);
    assert_eq!(deleted["name"], "SciFi Favs");

    // Re-fetch verifies removal
    let (st, after) = json_request(
        &srv.app,
        Method::GET,
        "/api/library/saved-searches",
        Some(&srv.admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(after["searches"].get("SciFi Favs").is_none());
    assert_eq!(after["searches"]["Unread"], "rating:=0");

    // Deleting missing returns 404
    let (st, _) = json_request(
        &srv.app,
        Method::DELETE,
        "/api/library/saved-searches/DoesNotExist",
        Some(&srv.admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn tag_mapper_rename_split_remove_persists_in_db() {
    let srv = TestServer::new_auth_required().await;

    let mut b1 = NewBook::new("Book One");
    b1.authors = vec!["Author A".into()];
    b1.tags = vec!["sf".into(), "space/opera".into(), "junk".into()];
    let rec1 = srv.lib.add_book(b1).await.unwrap();

    let mut b2 = NewBook::new("Book Two");
    b2.authors = vec!["Author B".into()];
    b2.tags = vec!["history".into()];
    let rec2 = srv.lib.add_book(b2).await.unwrap();

    let (st, resp) = json_request(
        &srv.app,
        Method::POST,
        "/api/library/tag-mapper",
        Some(&srv.admin_tok),
        Some(json!({
            "rules": [
                {
                    "match_pattern": "sf",
                    "action": "rename",
                    "replacement": "Science Fiction"
                },
                {
                    "match_pattern": "space/opera",
                    "action": "split",
                    "delimiter": "/"
                },
                {
                    "match_pattern": "junk",
                    "action": "remove"
                }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "tag-mapper: {resp}");
    assert_eq!(resp["changed_books"], 1);

    // Verify persisted in DB directly
    let updated1 = srv.lib.get_book(rec1.id).await.unwrap();
    let mut tags1 = updated1.tags.clone();
    tags1.sort();
    assert_eq!(tags1, vec!["Science Fiction", "opera", "space"]);

    let unchanged2 = srv.lib.get_book(rec2.id).await.unwrap();
    assert_eq!(unchanged2.tags, vec!["history"]);

    // Verify reflected via HTTP GET /api/books/{id}
    let (st, http_b1) = json_request(
        &srv.app,
        Method::GET,
        &format!("/api/books/{}", rec1.id),
        Some(&srv.admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mut http_tags: Vec<String> = http_b1["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    http_tags.sort();
    assert_eq!(http_tags, vec!["Science Fiction", "opera", "space"]);
}

#[tokio::test]
async fn catalog_exports_csv_xml_bibtex_epub_and_rejects_bad_format() {
    let srv = TestServer::new_auth_required().await;

    let mut b = NewBook::new("Dune");
    b.authors = vec!["Frank Herbert".into()];
    b.publisher = Some("Chilton".into());
    b.series = Some("Dune Chronicles".into());
    b.series_index = Some(1.0);
    b.tags = vec!["Sci-Fi".into()];
    b.identifiers.insert("isbn".into(), "9780441172719".into());
    srv.lib.add_book(b).await.unwrap();

    // CSV
    let (st, hdrs, bytes) = raw_request(
        &srv.app,
        Method::GET,
        "/api/library/catalog?format=csv",
        Some(&srv.admin_tok),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        hdrs.get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/csv")
    );
    let csv = String::from_utf8(bytes).unwrap();
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.len(), 2, "expected header + 1 row, got:\n{csv}");
    assert!(lines[0].contains("title,authors"));
    assert!(lines[1].contains("Dune") && lines[1].contains("Frank Herbert"));

    // XML
    let (st, hdrs, bytes) = raw_request(
        &srv.app,
        Method::GET,
        "/api/library/catalog?format=xml",
        Some(&srv.admin_tok),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        hdrs.get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("application/xml")
    );
    let xml = String::from_utf8(bytes).unwrap();
    let doc = roxmltree::Document::parse(&xml).expect("valid XML catalog");
    let records: Vec<_> = doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "record")
        .collect();
    assert_eq!(records.len(), 1);
    assert!(xml.contains("<title>Dune</title>"));
    assert!(xml.contains("<author>Frank Herbert</author>"));

    // BibTeX
    let (st, hdrs, bytes) = raw_request(
        &srv.app,
        Method::GET,
        "/api/library/catalog?format=bibtex",
        Some(&srv.admin_tok),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        hdrs.get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("application/x-bibtex")
    );
    let bib = String::from_utf8(bytes).unwrap();
    assert!(bib.contains("@book{book_"), "bib: {bib}");
    assert!(bib.contains("title = {Dune}"));
    assert!(bib.contains("author = {Frank Herbert}"));
    assert!(bib.contains("isbn = {9780441172719}"));

    // EPUB
    let (st, hdrs, bytes) = raw_request(
        &srv.app,
        Method::GET,
        "/api/library/catalog?format=epub",
        Some(&srv.admin_tok),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get(header::CONTENT_TYPE).unwrap().to_str().unwrap(),
        "application/epub+zip"
    );
    let entries = inspect_epub_entries(&bytes).expect("valid catalog EPUB zip");
    assert!(!entries.is_empty());

    // Unknown format rejected with 400
    let (st, _) = json_request(
        &srv.app,
        Method::GET,
        "/api/library/catalog?format=yaml",
        Some(&srv.admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn check_library_healthy_and_detects_missing_format_and_anomalies() {
    let srv = TestServer::new_auth_required().await;
    let book_id = upload_epub_book(&srv, "Healthy Book", "Intact content.").await;

    // Healthy library passes
    let (st, healthy) = json_request(
        &srv.app,
        Method::POST,
        "/api/library/check",
        Some(&srv.admin_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "healthy: {healthy}");
    assert_eq!(healthy["ok"], true, "expected ok=true: {healthy}");
    assert_eq!(healthy["missing_format_files"], json!([]));
    assert_eq!(healthy["extra_unindexed_files"], json!([]));
    assert_eq!(healthy["orphan_folders"], json!([]));

    // Delete format file + drop an extra file + create an orphan folder
    let book = srv.lib.get_book(book_id).await.unwrap();
    let epub_path = &book.formats[0].path;
    fs::remove_file(epub_path).expect("remove epub file");

    let book_dir = srv.lib.root().join(&book.path);
    fs::write(book_dir.join("stray.tmp"), b"orphan").expect("write stray file");
    fs::create_dir_all(srv.lib.root().join("Ghost Author").join("Ghost Book"))
        .expect("create orphan dir");

    let (st, report) = json_request(
        &srv.app,
        Method::POST,
        "/api/library/check",
        Some(&srv.admin_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "anomalies: {report}");
    assert_eq!(report["ok"], false, "expected ok=false: {report}");
    assert!(
        !report["missing_format_files"].as_array().unwrap().is_empty(),
        "missing format file not detected: {report}"
    );
    assert!(
        !report["extra_unindexed_files"].as_array().unwrap().is_empty(),
        "extra unindexed file not detected: {report}"
    );
    assert!(
        !report["orphan_folders"].as_array().unwrap().is_empty(),
        "orphan folder not detected: {report}"
    );
}

#[tokio::test]
async fn global_annotations_spans_multiple_books_and_scopes_to_user() {
    let srv = TestServer::new_auth_required().await;
    let b1 = srv.lib.add_book(NewBook::new("First Book")).await.unwrap();
    let b2 = srv.lib.add_book(NewBook::new("Second Book")).await.unwrap();

    // Admin creates annotations on both books
    let (st, a1) = json_request(
        &srv.app,
        Method::POST,
        &format!("/api/books/{}/annotations", b1.id),
        Some(&srv.admin_tok),
        Some(json!({
            "chapter_index": 0,
            "start_offset": 0,
            "end_offset": 12,
            "color": "yellow",
            "kind": "highlight",
            "quote": "First quote",
            "note": "First note"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "a1: {a1}");

    let (st, a2) = json_request(
        &srv.app,
        Method::POST,
        &format!("/api/books/{}/annotations", b2.id),
        Some(&srv.admin_tok),
        Some(json!({
            "chapter_index": 1,
            "start_offset": 5,
            "end_offset": 20,
            "color": "blue",
            "kind": "note",
            "quote": "Second quote",
            "note": "Second note"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "a2: {a2}");

    // Member has no annotations
    let (st, member_anns) = json_request(
        &srv.app,
        Method::GET,
        "/api/annotations",
        Some(&srv.member_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "member anns: {member_anns}");
    assert_eq!(member_anns["annotations"].as_array().unwrap().len(), 0);

    // Admin sees annotations across both books with book metadata joined
    let (st, admin_anns) = json_request(
        &srv.app,
        Method::GET,
        "/api/annotations",
        Some(&srv.admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "admin anns: {admin_anns}");
    let items = admin_anns["annotations"].as_array().unwrap();
    assert_eq!(items.len(), 2, "expected 2 annotations: {admin_anns}");

    let has_b1 = items.iter().any(|i| {
        i["book_id"] == b1.id
            && i["book_title"] == "First Book"
            && i["quote"] == "First quote"
            && i["note"] == "First note"
    });
    let has_b2 = items.iter().any(|i| {
        i["book_id"] == b2.id
            && i["book_title"] == "Second Book"
            && i["quote"] == "Second quote"
            && i["note"] == "Second note"
    });
    assert!(has_b1 && has_b2, "missing expected book annotations: {admin_anns}");
}

#[tokio::test]
async fn similar_books_ranks_by_shared_author_series_and_tags() {
    let srv = TestServer::new_auth_required().await;

    let mut target = NewBook::new("Target");
    target.authors = vec!["Frank Herbert".into()];
    target.series = Some("Dune".into());
    target.tags = vec!["Sci-Fi".into(), "Classic".into()];
    let target = srv.lib.add_book(target).await.unwrap();

    // Strongest match: same series (+4), author (+3), 2 tags (+4) = 11
    let mut best = NewBook::new("Best Match");
    best.authors = vec!["Frank Herbert".into()];
    best.series = Some("Dune".into());
    best.tags = vec!["Sci-Fi".into(), "Classic".into()];
    let best = srv.lib.add_book(best).await.unwrap();

    // Medium match: same author (+3)
    let mut mid = NewBook::new("Author Match");
    mid.authors = vec!["Frank Herbert".into()];
    mid.tags = vec!["Biography".into()];
    let mid = srv.lib.add_book(mid).await.unwrap();

    // Weak match: one shared tag (+2)
    let mut weak = NewBook::new("Tag Match");
    weak.authors = vec!["Other Author".into()];
    weak.tags = vec!["Sci-Fi".into()];
    let weak = srv.lib.add_book(weak).await.unwrap();

    // Unrelated: score 0 (must be excluded)
    let mut unrelated = NewBook::new("Unrelated");
    unrelated.authors = vec!["Nobody".into()];
    unrelated.tags = vec!["Cooking".into()];
    let _unrelated = srv.lib.add_book(unrelated).await.unwrap();

    let (st, resp) = json_request(
        &srv.app,
        Method::GET,
        &format!("/api/books/{}/similar", target.id),
        Some(&srv.member_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "similar: {resp}");
    assert_eq!(resp["book_id"], target.id);
    let ids: Vec<i64> = resp["books"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![best.id, mid.id, weak.id]);
}

#[tokio::test]
async fn random_book_returns_valid_book_dto_or_null_when_empty() {
    let srv = TestServer::new_auth_required().await;

    // Empty library
    let (st, empty) = json_request(
        &srv.app,
        Method::GET,
        "/api/library/random",
        Some(&srv.member_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "empty random: {empty}");
    assert!(empty["book"].is_null());

    // Populated library
    let mut ids = Vec::new();
    for title in ["Alpha", "Beta", "Gamma"] {
        let mut b = NewBook::new(title);
        b.authors = vec!["Author".into()];
        ids.push(srv.lib.add_book(b).await.unwrap().id);
    }

    let (st, resp) = json_request(
        &srv.app,
        Method::GET,
        "/api/library/random",
        Some(&srv.member_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "random: {resp}");
    let book_id = resp["book"]["id"].as_i64().expect("book.id");
    assert!(ids.contains(&book_id), "unexpected book id: {resp}");
    assert!(resp["book"]["title"].is_string());
    assert!(resp["book"]["authors"].is_array());
}

#[tokio::test]
async fn template_test_evaluates_real_book_metadata() {
    let srv = TestServer::new_auth_required().await;

    let mut b = NewBook::new("Dune");
    b.authors = vec!["Frank Herbert".into()];
    b.series = Some("Dune Chronicles".into());
    b.series_index = Some(1.0);
    let rec = srv.lib.add_book(b).await.unwrap();

    let (st, resp) = json_request(
        &srv.app,
        Method::POST,
        "/api/library/template-test",
        Some(&srv.member_tok),
        Some(json!({
            "book_id": rec.id,
            "template": "{series} #{series_index:0>2s} - {title} ({authors})"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "template: {resp}");
    assert_eq!(resp["book_id"], rec.id);
    assert_eq!(resp["result"], "Dune Chronicles #01 - Dune (Frank Herbert)");

    let (st, prog) = json_request(
        &srv.app,
        Method::POST,
        "/api/library/template-test",
        Some(&srv.member_tok),
        Some(json!({
            "book_id": rec.id,
            "template": r#"program: strcat(field("authors"), " :: ", field("title"))"#
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "program template: {prog}");
    assert_eq!(prog["result"], "Frank Herbert :: Dune");

    // Missing book returns 404
    let (st, _) = json_request(
        &srv.app,
        Method::POST,
        "/api/library/template-test",
        Some(&srv.member_tok),
        Some(json!({
            "book_id": 9999,
            "template": "{title}"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn epub_editor_roundtrip_persists_in_zip_and_checks_validity() {
    let srv = TestServer::new_auth_required().await;
    let book_id = upload_epub_book(&srv, "Editable Book", "Original chapter text.").await;

    // 1. List files
    let (st, listed) = json_request(
        &srv.app,
        Method::GET,
        &format!("/api/books/{book_id}/editor/files"),
        Some(&srv.admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "editor/files: {listed}");
    let entries = listed["entries"].as_array().unwrap();
    let xhtml_entry = entries
        .iter()
        .find(|e| {
            e["name"]
                .as_str()
                .map(|n| n.ends_with(".xhtml") && !n.ends_with("nav.xhtml"))
                .unwrap_or(false)
        })
        .unwrap_or_else(|| panic!("no chapter xhtml found in {listed}"));
    let xhtml_path = xhtml_entry["name"].as_str().unwrap().to_string();

    // 2. Read original XHTML
    let (st, orig) = json_request(
        &srv.app,
        Method::GET,
        &format!("/api/books/{book_id}/editor/file?path={xhtml_path}"),
        Some(&srv.admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "editor/file GET: {orig}");
    assert_eq!(orig["path"], xhtml_path);
    let orig_content = orig["content"].as_str().unwrap();
    assert!(
        orig_content.contains("Original chapter text."),
        "unexpected content: {orig_content}"
    );

    // 3. Modify XHTML via PUT and verify persisted both via HTTP and raw ZIP on disk
    let edited_content = orig_content.replace("Original chapter text.", "Revised chapter prose.");
    let (st, saved) = json_request(
        &srv.app,
        Method::PUT,
        &format!("/api/books/{book_id}/editor/file"),
        Some(&srv.admin_tok),
        Some(json!({ "path": xhtml_path, "content": edited_content })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "editor/file PUT: {saved}");
    assert_eq!(saved["saved"], true);
    assert_eq!(saved["path"], xhtml_path);

    let (st, reread) = json_request(
        &srv.app,
        Method::GET,
        &format!("/api/books/{book_id}/editor/file?path={xhtml_path}"),
        Some(&srv.admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        reread["content"]
            .as_str()
            .unwrap()
            .contains("Revised chapter prose.")
    );

    let book = srv.lib.get_book(book_id).await.unwrap();
    let disk_bytes = fs::read(&book.formats[0].path).unwrap();
    let zip_entry = read_epub_entry(&disk_bytes, &xhtml_path).unwrap();
    let zip_text = String::from_utf8(zip_entry).unwrap();
    assert!(zip_text.contains("Revised chapter prose."));

    // 4. Check valid EPUB -> no errors
    let (st, check_ok) = json_request(
        &srv.app,
        Method::POST,
        &format!("/api/books/{book_id}/editor/check"),
        Some(&srv.admin_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "editor/check: {check_ok}");
    assert_eq!(check_ok["book_id"], book_id);
    assert!(
        check_ok["issues"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["severity"] != "error"),
        "unexpected errors in valid EPUB: {check_ok}"
    );

    // 5. Write malformed XHTML -> check detects error
    let (st, _) = json_request(
        &srv.app,
        Method::PUT,
        &format!("/api/books/{book_id}/editor/file"),
        Some(&srv.admin_tok),
        Some(json!({ "path": xhtml_path, "content": "<html><body><p>unclosed" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, check_bad) = json_request(
        &srv.app,
        Method::POST,
        &format!("/api/books/{book_id}/editor/check"),
        Some(&srv.admin_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        check_bad["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["code"] == "invalid_xhtml" && i["severity"] == "error"),
        "expected invalid_xhtml error: {check_bad}"
    );

    // 6. Missing entry returns 404
    let (st, _) = json_request(
        &srv.app,
        Method::GET,
        &format!("/api/books/{book_id}/editor/file?path=OEBPS/nonexistent.xhtml"),
        Some(&srv.admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 7. Book without EPUB returns 404
    let (st, txt_book) = json_request(
        &srv.app,
        Method::POST,
        "/api/books",
        Some(&srv.admin_tok),
        Some(json!({
            "title": "TXT Only",
            "format": "TXT",
            "content_text": "No epub here"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let txt_id = txt_book["id"].as_i64().unwrap();
    let (st, _) = json_request(
        &srv.app,
        Method::GET,
        &format!("/api/books/{txt_id}/editor/files"),
        Some(&srv.admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn epub_editor_rejects_path_traversal() {
    let srv = TestServer::new_auth_required().await;
    let book_id = upload_epub_book(&srv, "Safe Book", "Safe body.").await;

    for bad_path in ["../etc/passwd", "/etc/passwd", "OEBPS/../../secret.txt"] {
        let (st, resp) = json_request(
            &srv.app,
            Method::GET,
            &format!("/api/books/{book_id}/editor/file?path={bad_path}"),
            Some(&srv.admin_tok),
            None,
        )
        .await;
        assert!(
            matches!(
                st,
                StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
            ),
            "GET traversal '{bad_path}' returned {st}: {resp}"
        );

        let (st, resp) = json_request(
            &srv.app,
            Method::PUT,
            &format!("/api/books/{book_id}/editor/file"),
            Some(&srv.admin_tok),
            Some(json!({ "path": bad_path, "content": "pwned" })),
        )
        .await;
        assert!(
            matches!(
                st,
                StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
            ),
            "PUT traversal '{bad_path}' returned {st}: {resp}"
        );
    }
}

#[tokio::test]
async fn catalog_json_export_returns_json_records() {
    let srv = TestServer::new_auth_required().await;
    let mut b = NewBook::new("Dune");
    b.authors = vec!["Frank Herbert".into()];
    srv.lib.add_book(b).await.unwrap();

    let (st, hdrs, bytes) = raw_request(
        &srv.app,
        Method::GET,
        "/api/library/catalog?format=json",
        Some(&srv.admin_tok),
        None,
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "catalog?format=json failed: {}",
        String::from_utf8_lossy(&bytes)
    );
    let ct = hdrs
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        ct.contains("json"),
        "expected JSON content-type, got '{ct}'"
    );
    let parsed: Value = serde_json::from_slice(&bytes).expect("valid JSON catalog");
    assert!(!parsed.to_string().is_empty());
    assert!(parsed.to_string().contains("Dune"));
}
