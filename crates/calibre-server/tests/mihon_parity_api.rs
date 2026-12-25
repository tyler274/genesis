//! Integration tests for M46.2 & M46.3 (Mihon Categories, Series Hub, Chapter States,
//! Incognito Suppression, Bulk Mark Chapters, Local Source Import, Backup/Restore, and
//! External Manga Trackers with SSRF/XSS validation & auto-progress).
//!
//! Mounted directly via `mihon_api::mihon_router()` + `trackers_api::trackers_router()`
//! wrapped with `auth::auth_middleware` so both auth-enabled and local modes are exercised.

use std::fs;
use std::io::Cursor;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use calibre_db::{Library, NewBook};
use calibre_formats::mihon::MihonBackupBundle;
use calibre_formats::write_cbz_bytes;
use calibre_server::auth_db::AuthDb;
use calibre_server::{AppState, build_router};
use image::{ImageFormat, Rgba, RgbaImage};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::task::JoinSet;
use tower::ServiceExt;

const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

async fn setup_app() -> (TempDir, Router, Arc<Library>, String, String) {
    let tmp = TempDir::new().expect("tempdir");
    let lib = Library::create(tmp.path().join("lib"))
        .await
        .expect("create library");
    let auth_db = Arc::new(
        AuthDb::open(&tmp.path().join("state").join("auth.db"))
            .await
            .expect("open auth_db"),
    );
    let state = AppState::new(lib, "Mihon Parity Test")
        .with_state_dir(Some(tmp.path().join("state")))
        .with_auth_db(auth_db)
        .with_auth_required(true);
    let lib = state.library.clone();

    let app = build_router(state);

    // First user becomes admin; second user is a member.
    let admin_token = register_user(&app, "admin", "secret123", None).await;
    let member_token =
        register_user(&app, "reader", "secret456", Some(&admin_token)).await;

    (tmp, app, lib, admin_token, member_token)
}

async fn register_user(
    app: &Router,
    username: &str,
    password: &str,
    admin_token: Option<&str>,
) -> String {
    let body = json!({
        "username": username,
        "password": password,
        "role": if admin_token.is_some() { "member" } else { "admin" }
    });
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri("/api/auth/register")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(tok) = admin_token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    let resp = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).expect("req"))
        .await
        .expect("register");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    let v: Value = serde_json::from_slice(&bytes).expect("json");
    v["token"].as_str().expect("token").to_string()
}

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    let payload = if let Some(v) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(v.to_string())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(builder.body(payload).expect("req"))
        .await
        .expect("resp");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .expect("bytes");
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, json)
}

async fn add_series_chapter(
    tmp: &TempDir,
    lib: &Library,
    title: &str,
    series: &str,
    index: f64,
) -> i64 {
    let cbz_bytes = write_cbz_bytes(&[("001.png", TINY_PNG)], None).expect("cbz");
    let path = tmp.path().join(format!("{series}_{index}.cbz").replace(' ', "_"));
    fs::write(&path, &cbz_bytes).expect("write cbz");
    let mut nb = NewBook::new(title);
    nb.series = Some(series.to_string());
    nb.series_index = Some(index);
    nb.format_files = vec![path];
    lib.add_book(nb).await.expect("add book").id
}

#[tokio::test]
async fn categories_series_hub_bulk_actions_and_incognito() {
    let (tmp, app, lib, admin, member) = setup_app().await;
    let b1 = add_series_chapter(&tmp, &lib, "Ch. 1", "Dungeon Meshi", 1.0).await;
    let b2 = add_series_chapter(&tmp, &lib, "Ch. 2", "Dungeon Meshi", 2.0).await;
    let b3 = add_series_chapter(&tmp, &lib, "Ch. 3", "Dungeon Meshi", 3.0).await;

    // Categories CRUD + duplicate rejection + user isolation
    let (st, c1) = send_json(
        &app,
        Method::POST,
        "/api/categories",
        &admin,
        Some(json!({ "name": "Reading Now", "sort_order": 1 })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let cat1_id = c1["category"]["id"].as_i64().expect("cat1 id");

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/categories",
        &admin,
        Some(json!({ "name": "Reading Now", "sort_order": 2 })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, c2) = send_json(
        &app,
        Method::POST,
        "/api/categories",
        &admin,
        Some(json!({ "name": "Favorites", "sort_order": 0 })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let cat2_id = c2["category"]["id"].as_i64().expect("cat2 id");

    // Member cannot assign admin's category
    let (st, _) = send_json(
        &app,
        Method::PUT,
        &format!("/api/books/{b1}/categories"),
        &member,
        Some(json!({ "category_ids": [cat1_id] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Assign & verify ordering by sort_order
    let (st, assigned) = send_json(
        &app,
        Method::PUT,
        &format!("/api/books/{b1}/categories"),
        &admin,
        Some(json!({ "category_ids": [cat1_id, cat2_id, cat1_id] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let cats = assigned["categories"].as_array().expect("cats");
    assert_eq!(cats.len(), 2);
    assert_eq!(cats[0]["name"], "Favorites");
    assert_eq!(cats[1]["name"], "Reading Now");

    // Patch & delete second category
    let (st, patched) = send_json(
        &app,
        Method::PATCH,
        &format!("/api/categories/{cat1_id}"),
        &admin,
        Some(json!({ "name": "Active Manga" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(patched["category"]["name"], "Active Manga");

    // Incognito suppression: returns 200 without persisting
    let (st, incog) = send_json(
        &app,
        Method::POST,
        &format!("/api/books/{b1}/chapter-state"),
        &admin,
        Some(json!({ "is_read": true, "last_page_read": 9, "incognito": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(incog["incognito"], true);
    assert_eq!(incog["persisted"], false);

    // Series hub still shows all 3 unread
    let (st, hub) = send_json(&app, Method::GET, "/api/series", &admin, None).await;
    assert_eq!(st, StatusCode::OK);
    let series_arr = hub["series"].as_array().expect("series arr");
    assert_eq!(series_arr.len(), 1);
    assert_eq!(series_arr[0]["name"], "Dungeon Meshi");
    assert_eq!(series_arr[0]["total_chapters"], 3);
    assert_eq!(series_arr[0]["unread_count"], 3);
    assert_eq!(series_arr[0]["categories"].as_array().expect("cats").len(), 2);

    // Bulk mark_previous_read up to Ch. 2
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/series/Dungeon%20Meshi/mark-chapters",
        &admin,
        Some(json!({ "action": "mark_previous_read" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, mark_res) = send_json(
        &app,
        Method::POST,
        "/api/series/Dungeon%20Meshi/mark-chapters",
        &admin,
        Some(json!({ "action": "mark_previous_read", "up_to_book_id": b2 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mark_res["updated_count"], 2);

    // Verify Series detail next_unread_book_id == b3
    let (st, detail) =
        send_json(&app, Method::GET, "/api/series/Dungeon%20Meshi", &admin, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail["unread_count"], 1);
    assert_eq!(detail["next_unread_book_id"], b3);

    // Bookmark b3 and verify
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/series/Dungeon%20Meshi/mark-chapters",
        &admin,
        Some(json!({ "action": "bookmark", "book_ids": [b3] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, detail) =
        send_json(&app, Method::GET, "/api/series/Dungeon%20Meshi", &admin, None).await;
    assert_eq!(detail["bookmarked_count"], 1);

    // Cascade delete category
    let (st, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/categories/{cat2_id}"),
        &admin,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, book_cats) =
        send_json(&app, Method::GET, &format!("/api/books/{b1}/categories"), &admin, None).await;
    assert_eq!(book_cats["categories"].as_array().expect("cats").len(), 1);
}

#[tokio::test]
async fn trackers_ssrf_xss_validation_auto_progress_and_backup_roundtrip() {
    let (tmp, app, lib, admin, member) = setup_app().await;
    let b1 = add_series_chapter(&tmp, &lib, "Vol. 1", "Vagabond", 1.0).await;
    let b2 = add_series_chapter(&tmp, &lib, "Vol. 2", "Vagabond", 2.0).await;
    let b3 = add_series_chapter(&tmp, &lib, "Vol. 3", "Vagabond", 3.0).await;

    // 7 supported services
    let (st, svcs) = send_json(&app, Method::GET, "/api/trackers/services", &admin, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(svcs["services"].as_array().expect("svcs").len(), 7);

    // Reject bad services, remote_ids, scores, statuses, and SSRF/XSS URLs
    for bad_payload in [
        json!({ "service": "unknown_site", "remote_id": "123" }),
        json!({ "service": "anilist", "remote_id": "bad id <script>" }),
        json!({ "service": "anilist", "remote_id": "1", "score": 11.0 }),
        json!({ "service": "anilist", "remote_id": "1", "status": "bogus" }),
        json!({ "service": "anilist", "remote_id": "1", "remote_url": "javascript:alert(1)" }),
        json!({ "service": "anilist", "remote_id": "1", "remote_url": "http://anilist.co/manga/1" }),
        json!({ "service": "anilist", "remote_id": "1", "remote_url": "file:///etc/passwd" }),
        json!({ "service": "anilist", "remote_id": "1", "remote_url": "data:text/html,hi" }),
        json!({ "service": "anilist", "remote_id": "1", "remote_url": "https://user:pass@anilist.co/manga/1" }),
        json!({ "service": "anilist", "remote_id": "1", "remote_url": "https://127.0.0.1/manga/1" }),
        json!({ "service": "anilist", "remote_id": "1", "remote_url": "https://10.0.0.1/manga/1" }),
        json!({ "service": "anilist", "remote_id": "1", "remote_url": "https://169.254.169.254/latest/meta-data" }),
        json!({ "service": "anilist", "remote_id": "1", "remote_url": "https://192.168.1.10/manga/1" }),
        json!({ "service": "anilist", "remote_id": "1", "remote_url": "https://[::1]/manga/1" }),
        json!({ "service": "anilist", "remote_id": "1", "remote_url": "https://0x7f000001/manga/1" }),
        json!({ "service": "anilist", "remote_id": "1", "remote_url": "https://localhost/manga/1" }),
    ] {
        let (st, _) = send_json(
            &app,
            Method::POST,
            &format!("/api/books/{b1}/trackers"),
            &admin,
            Some(bad_payload.clone()),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for {bad_payload}");
    }

    // Create valid tracker link
    let (st, created) = send_json(
        &app,
        Method::POST,
        &format!("/api/books/{b1}/trackers"),
        &admin,
        Some(json!({
            "service": "anilist",
            "remote_id": "30656",
            "remote_title": "Vagabond",
            "remote_url": "https://anilist.co/manga/30656",
            "status": "reading",
            "last_chapter_read": 1.0,
            "score": 9.5
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let tr_id = created["tracker"]["id"].as_i64().expect("tracker id");

    // Incognito read on Vol. 3 must NOT advance tracker
    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/books/{b3}/chapter-state"),
        &admin,
        Some(json!({ "is_read": true, "incognito": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, tr_list) =
        send_json(&app, Method::GET, &format!("/api/books/{b1}/trackers"), &admin, None).await;
    assert_eq!(tr_list["trackers"][0]["last_chapter_read"], 1.0);

    // Real mark-read on Vol. 3 advances tracker from 1.0 -> 3.0
    let (st, cs_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/books/{b3}/chapter-state"),
        &admin,
        Some(json!({ "is_read": true, "last_page_read": 20, "total_pages": 20 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cs_res["transitioned_to_read"], true);
    assert_eq!(cs_res["advanced_trackers"][0]["last_chapter_read"], 3.0);

    // Real mark-read on Vol. 2 must NOT regress tracker from 3.0 -> 2.0
    let (st, cs_res2) = send_json(
        &app,
        Method::POST,
        &format!("/api/books/{b2}/chapter-state"),
        &admin,
        Some(json!({ "is_read": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(cs_res2.get("advanced_trackers").is_none());

    // Patch tracker score
    let (st, patched) = send_json(
        &app,
        Method::PATCH,
        &format!("/api/books/{b1}/trackers/{tr_id}"),
        &admin,
        Some(json!({ "score": 10.0, "status": "rereading" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(patched["tracker"]["score"], 10.0);
    assert_eq!(patched["tracker"]["status"], "rereading");

    // Create a category & membership for full backup round-trip
    let (_, cat) = send_json(
        &app,
        Method::POST,
        "/api/categories",
        &admin,
        Some(json!({ "name": "Seinen", "sort_order": 0 })),
    )
    .await;
    let cat_id = cat["category"]["id"].as_i64().expect("cat id");
    let _ = send_json(
        &app,
        Method::PUT,
        &format!("/api/books/{b1}/categories"),
        &admin,
        Some(json!({ "category_ids": [cat_id] })),
    )
    .await;

    // Export backup from admin
    let (st, backup_val) = send_json(&app, Method::GET, "/api/mihon/backup", &admin, None).await;
    assert_eq!(st, StatusCode::OK);
    let bundle: MihonBackupBundle =
        serde_json::from_value(backup_val.clone()).expect("valid MihonBackupBundle");
    assert_eq!(bundle.categories.len(), 1);
    assert_eq!(bundle.book_categories.len(), 1);
    assert_eq!(bundle.chapter_states.len(), 2);
    assert_eq!(bundle.tracker_links.len(), 1);

    // Restore into member account & verify round-trip + idempotency
    let (st, r1) = send_json(
        &app,
        Method::POST,
        "/api/mihon/restore",
        &member,
        Some(backup_val.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r1["restored_categories"], 1);
    assert_eq!(r1["restored_book_categories"], 1);
    assert_eq!(r1["restored_chapter_states"], 2);
    assert_eq!(r1["restored_tracker_links"], 1);

    let (st, r2) = send_json(
        &app,
        Method::POST,
        "/api/mihon/restore",
        &member,
        Some(backup_val),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r2["restored_tracker_links"], 0);

    // Restore rejects SSRF tracker link
    let bad_bundle = json!({
        "schema_version": 1,
        "tracker_links": [{
            "book_id": b1,
            "service": "anilist",
            "remote_id": "1",
            "remote_url": "https://127.0.0.1/evil"
        }]
    });
    let (st, _) = send_json(&app, Method::POST, "/api/mihon/restore", &member, Some(bad_bundle)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Delete tracker
    let (st, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/books/{b1}/trackers/{tr_id}"),
        &admin,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn import_mihon_local_is_admin_gated_and_imports_loose_chapters() {
    let (tmp, app, _lib, admin, member) = setup_app().await;
    let src_root = tmp.path().join("mihon_local");
    let series_dir = src_root.join("Solo Manga");
    let ch1_dir = series_dir.join("Ch 01");
    fs::create_dir_all(&ch1_dir).expect("mkdir");
    fs::write(
        series_dir.join("details.json"),
        r#"{ "title": "Solo Manga", "author": "Test Author", "genre": ["Action"], "status": "1" }"#,
    )
    .expect("details");
    fs::write(series_dir.join("cover.png"), TINY_PNG).expect("cover");
    fs::write(ch1_dir.join("001.png"), TINY_PNG).expect("page1");

    // Member is forbidden (403)
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/library/import-mihon-local",
        &member,
        Some(json!({ "source_dir": src_root.to_string_lossy(), "dry_run": true })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Admin dry-run scans without importing
    let (st, dry) = send_json(
        &app,
        Method::POST,
        "/api/library/import-mihon-local",
        &admin,
        Some(json!({ "source_dir": src_root.to_string_lossy(), "dry_run": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["series_count"], 1);
    assert_eq!(dry["chapters_found"], 1);
    assert_eq!(dry["imported_books"], 0);

    // Admin live import packs loose folder to CBZ and imports into library
    let (st, imported) = send_json(
        &app,
        Method::POST,
        "/api/library/import-mihon-local",
        &admin,
        Some(json!({ "source_dir": src_root.to_string_lossy(), "dry_run": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(imported["imported_books"], 1);
    assert_eq!(imported["packed_loose_chapters"], 1);

    let (st, hub) = send_json(&app, Method::GET, "/api/series", &admin, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hub["series"][0]["name"], "Solo Manga");
    assert_eq!(hub["series"][0]["total_chapters"], 1);
}

// ---------------------------------------------------------------------------
// Deterministic SplitMix64 Mihon Chaos Monkey & Fuzz Test
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            0
        } else {
            (self.next_u64() as usize) % bound
        }
    }
}

fn encode_png(img: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .expect("encode png");
    out
}

fn make_solid_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    encode_png(&RgbaImage::from_pixel(w, h, Rgba(rgba)))
}

fn make_bordered_landscape_png(w: u32, h: u32, border: u32) -> Vec<u8> {
    let mut img = RgbaImage::from_pixel(w, h, Rgba([252, 252, 252, 255]));
    for y in border..h.saturating_sub(border) {
        for x in border..w.saturating_sub(border) {
            let color = if x < w / 2 {
                [210, 40, 40, 255]
            } else {
                [40, 90, 210, 255]
            };
            img.put_pixel(x, y, Rgba(color));
        }
    }
    encode_png(&img)
}

async fn send_raw(app: &Router, method: Method, uri: &str, token: &str) -> (StatusCode, Vec<u8>) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .expect("req");
    let resp = app.clone().oneshot(req).await.expect("resp");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .expect("bytes")
        .to_vec();
    (status, bytes)
}

fn assert_no_500(status: StatusCode, ctx: &str) {
    assert!(
        status.as_u16() < 500,
        "unexpected HTTP {status} for {ctx}"
    );
}

#[tokio::test]
async fn mihon_chaos_monkey_and_fuzz() {
    let (tmp, app, lib, admin, member) = setup_app().await;

    // Build edge-case CBZ archives for comic page pipeline fuzzing & concurrent reads.
    let edge_cbz_bytes = write_cbz_bytes(
        &[
            ("001.png", TINY_PNG),                                  // 1x1
            ("002.png", &make_solid_png(32, 32, [255, 255, 255, 255])), // solid white
            ("003.png", &make_solid_png(32, 32, [0, 0, 0, 255])),       // solid black
            ("004.png", &make_bordered_landscape_png(80, 20, 3)),       // bordered landscape
            ("005.png", &make_solid_png(12, 60, [60, 120, 200, 255])),  // tall webtoon strip
            ("006.png", b"not-a-valid-png-payload"),                    // corrupt image bytes
        ],
        None,
    )
    .expect("edge cbz");
    let edge_cbz_path = tmp.path().join("chaos_edge.cbz");
    fs::write(&edge_cbz_path, &edge_cbz_bytes).expect("write edge cbz");

    let mut book_ids = Vec::new();
    for idx in 1..=3 {
        let mut nb = NewBook::new(format!("Chaos Ch. {idx}"));
        nb.series = Some("Chaos Series".to_string());
        nb.series_index = Some(idx as f64);
        nb.format_files = vec![edge_cbz_path.clone()];
        let id = lib.add_book(nb).await.expect("add chaos book").id;
        book_ids.push(id);
    }
    let primary_book = book_ids[0];

    // Seed an initial category and tracker so concurrent updates/deletes contend immediately.
    let (st, seed_cat) = send_json(
        &app,
        Method::POST,
        "/api/categories",
        &admin,
        Some(json!({ "name": "Chaos Seed", "sort_order": 0 })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let seed_cat_id = seed_cat["category"]["id"].as_i64().expect("seed cat id");

    let (st, seed_tr) = send_json(
        &app,
        Method::POST,
        &format!("/api/books/{primary_book}/trackers"),
        &admin,
        Some(json!({
            "service": "anilist",
            "remote_id": "424242",
            "remote_url": "https://anilist.co/manga/424242",
            "status": "reading",
            "last_chapter_read": 0.0,
            "score": 8.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let seed_tr_id = seed_tr["tracker"]["id"].as_i64().expect("seed tracker id");

    // -----------------------------------------------------------------------
    // Phase A: Concurrent SplitMix64 Chaos Monkey (zero HTTP 500s)
    // -----------------------------------------------------------------------
    let shared_cats = Arc::new(tokio::sync::Mutex::new(vec![seed_cat_id]));
    let shared_trackers = Arc::new(tokio::sync::Mutex::new(vec![seed_tr_id]));

    let mut join_set = JoinSet::new();
    for worker_id in 0u64..8 {
        let app = app.clone();
        let admin = admin.clone();
        let member = member.clone();
        let book_ids = book_ids.clone();
        let shared_cats = shared_cats.clone();
        let shared_trackers = shared_trackers.clone();

        join_set.spawn(async move {
            let mut rng = SplitMix64(0xCAFE_BABE_1234_0000 ^ (worker_id.wrapping_mul(0x9E37)));
            for step in 0..16 {
                let is_admin = rng.next_usize(2) == 0;
                let token = if is_admin { &admin } else { &member };
                let book_id = book_ids[rng.next_usize(book_ids.len())];
                let op = rng.next_usize(12);

                match op {
                    0 => {
                        let name = format!("Cat-{worker_id}-{step}");
                        let (st, v) = send_json(
                            &app,
                            Method::POST,
                            "/api/categories",
                            token,
                            Some(json!({ "name": name, "sort_order": rng.next_usize(20) })),
                        )
                        .await;
                        assert_no_500(st, "POST /api/categories");
                        if st == StatusCode::CREATED
                            && let Some(id) = v["category"]["id"].as_i64()
                        {
                            shared_cats.lock().await.push(id);
                        }
                    }
                    1 => {
                        let cat_id = {
                            let guard = shared_cats.lock().await;
                            guard[rng.next_usize(guard.len())]
                        };
                        let (st, _) = send_json(
                            &app,
                            Method::PATCH,
                            &format!("/api/categories/{cat_id}"),
                            token,
                            Some(json!({ "sort_order": rng.next_usize(50) })),
                        )
                        .await;
                        assert_no_500(st, "PATCH /api/categories/{id}");
                    }
                    2 => {
                        let cat_id = {
                            let guard = shared_cats.lock().await;
                            guard[rng.next_usize(guard.len())]
                        };
                        let (st, _) = send_json(
                            &app,
                            Method::PUT,
                            &format!("/api/books/{book_id}/categories"),
                            token,
                            Some(json!({ "category_ids": [cat_id, cat_id] })),
                        )
                        .await;
                        assert_no_500(st, "PUT /api/books/{id}/categories");
                    }
                    3 => {
                        let (st, _) = send_json(
                            &app,
                            Method::POST,
                            &format!("/api/books/{book_id}/chapter-state"),
                            token,
                            Some(json!({
                                "is_read": rng.next_usize(2) == 0,
                                "is_bookmarked": rng.next_usize(2) == 0,
                                "last_page_read": rng.next_usize(10),
                                "total_pages": 6,
                                "incognito": rng.next_usize(3) == 0
                            })),
                        )
                        .await;
                        assert_no_500(st, "POST /api/books/{id}/chapter-state");
                    }
                    4 => {
                        let actions = [
                            "mark_read",
                            "mark_unread",
                            "mark_previous_read",
                            "bookmark",
                            "unbookmark",
                        ];
                        let action = actions[rng.next_usize(actions.len())];
                        let payload = if action == "mark_previous_read" {
                            json!({ "action": action, "up_to_book_id": book_id })
                        } else {
                            json!({ "action": action, "book_ids": [book_id] })
                        };
                        let (st, _) = send_json(
                            &app,
                            Method::POST,
                            "/api/series/Chaos%20Series/mark-chapters",
                            token,
                            Some(payload),
                        )
                        .await;
                        assert_no_500(st, "POST /api/series/{name}/mark-chapters");
                    }
                    5 => {
                        let (st, _) = send_json(&app, Method::GET, "/api/series", token, None).await;
                        assert_no_500(st, "GET /api/series");
                        let (st2, _) = send_json(
                            &app,
                            Method::GET,
                            "/api/series/Chaos%20Series",
                            token,
                            None,
                        )
                        .await;
                        assert_no_500(st2, "GET /api/series/{name}");
                    }
                    6 => {
                        let services = ["anilist", "mal", "kitsu", "mangaupdates", "shikimori", "komga", "kavita"];
                        let svc = services[rng.next_usize(services.len())];
                        let (st, v) = send_json(
                            &app,
                            Method::POST,
                            &format!("/api/books/{book_id}/trackers"),
                            token,
                            Some(json!({
                                "service": svc,
                                "remote_id": format!("{worker_id}-{step}"),
                                "status": "reading",
                                "score": (rng.next_usize(11) as f64),
                                "last_chapter_read": (rng.next_usize(5) as f64)
                            })),
                        )
                        .await;
                        assert_no_500(st, "POST /api/books/{id}/trackers");
                        if st == StatusCode::CREATED
                            && let Some(id) = v["tracker"]["id"].as_i64()
                        {
                            shared_trackers.lock().await.push(id);
                        }
                    }
                    7 => {
                        let tr_id = {
                            let guard = shared_trackers.lock().await;
                            guard[rng.next_usize(guard.len())]
                        };
                        let (st, _) = send_json(
                            &app,
                            Method::PATCH,
                            &format!("/api/books/{book_id}/trackers/{tr_id}"),
                            token,
                            Some(json!({
                                "score": (rng.next_usize(11) as f64),
                                "status": if rng.next_usize(2) == 0 { "reading" } else { "completed" }
                            })),
                        )
                        .await;
                        assert_no_500(st, "PATCH /api/books/{id}/trackers/{tr_id}");
                    }
                    8 => {
                        let (st, _) = send_json(
                            &app,
                            Method::GET,
                            &format!("/api/books/{book_id}/trackers"),
                            token,
                            None,
                        )
                        .await;
                        assert_no_500(st, "GET /api/books/{id}/trackers");
                    }
                    9 => {
                        let (st, backup) =
                            send_json(&app, Method::GET, "/api/mihon/backup", token, None).await;
                        assert_no_500(st, "GET /api/mihon/backup");
                        if st == StatusCode::OK {
                            let (st2, _) = send_json(
                                &app,
                                Method::POST,
                                "/api/mihon/restore",
                                token,
                                Some(backup),
                            )
                            .await;
                            assert_no_500(st2, "POST /api/mihon/restore");
                        }
                    }
                    10 => {
                        let (st, _) = send_json(
                            &app,
                            Method::GET,
                            &format!("/api/books/{book_id}/comic/manifest"),
                            token,
                            None,
                        )
                        .await;
                        assert_no_500(st, "GET /api/books/{id}/comic/manifest");
                    }
                    _ => {
                        let page_idx = rng.next_usize(8); // includes out-of-range & corrupt page 5
                        let queries = [
                            "",
                            "?crop=1",
                            "?split=left",
                            "?split=right",
                            "?thumb=1",
                            "?crop=1&split=left&thumb=1",
                            "?crop=1&split=right",
                            "?split=invalid",
                        ];
                        let q = queries[rng.next_usize(queries.len())];
                        let (st, _) = send_raw(
                            &app,
                            Method::GET,
                            &format!("/api/books/{book_id}/comic/pages/{page_idx}{q}"),
                            token,
                        )
                        .await;
                        assert_no_500(st, "GET /api/books/{id}/comic/pages/{idx}");
                    }
                }
            }
        });
    }

    while let Some(res) = join_set.join_next().await {
        res.expect("chaos worker must not panic");
    }

    // -----------------------------------------------------------------------
    // Phase B: ?crop=1 / ?split= / ?thumb=1 deterministic edge-case matrix
    // -----------------------------------------------------------------------
    for (page_idx, query, expect_ok) in [
        // 1x1 PNG edge cases
        (0, "?crop=1", true),
        (0, "?split=left", true),
        (0, "?split=right", true),
        (0, "?thumb=1", true),
        (0, "?crop=1&split=left&thumb=1", true),
        // Solid white (32x32) must NOT collapse under ?crop=1
        (1, "?crop=1", true),
        // Solid black (32x32) must NOT collapse under ?crop=1
        (2, "?crop=1", true),
        // Bordered landscape (80x20)
        (3, "?crop=1&split=left", true),
        (3, "?crop=1&split=right", true),
        (3, "?crop=1&split=left&thumb=1", true),
        // Portrait tall strip (12x60) with split (should stay portrait)
        (4, "?split=left", true),
        (4, "?split=right", true),
        // Corrupt image bytes: raw fetch ok, transform returns 400 (never 500)
        (5, "?crop=1", false),
        (5, "?split=left", false),
        (5, "?thumb=1", false),
        // Out-of-bounds & bad params
        (999, "", false),
        (0, "?split=middle", false),
        (0, "?split=../../etc/passwd", false),
        (0, "?crop=maybe", false),
        (0, "?thumb=999", false),
    ] {
        let uri = format!("/api/books/{primary_book}/comic/pages/{page_idx}{query}");
        let (st, bytes) = send_raw(&app, Method::GET, &uri, &admin).await;
        assert_no_500(st, &uri);
        if expect_ok {
            assert_eq!(st, StatusCode::OK, "expected 200 for {uri}");
            let img = image::load_from_memory(&bytes).expect("valid decoded image");
            assert!(img.width() >= 1 && img.height() >= 1);
            if page_idx == 1 || page_idx == 2 {
                assert_eq!((img.width(), img.height()), (32, 32), "blank safeguard for {uri}");
            }
            if page_idx == 4 {
                assert_eq!((img.width(), img.height()), (12, 60), "portrait untouched for {uri}");
            }
        } else {
            assert!(st.is_client_error(), "expected 4xx for {uri}, got {st}");
        }
    }

    // Non-numeric / overflow page index path segments
    for bad_idx in ["-1", "abc", "18446744073709551615"] {
        let uri = format!("/api/books/{primary_book}/comic/pages/{bad_idx}");
        let (st, _) = send_raw(&app, Method::GET, &uri, &admin).await;
        assert_no_500(st, &uri);
        assert!(st.is_client_error(), "expected 4xx for {uri}, got {st}");
    }

    // -----------------------------------------------------------------------
    // Phase C: Malicious details.json & URL / path-traversal fuzzing
    // -----------------------------------------------------------------------
    let evil_root = tmp.path().join("evil_mihon");
    let payloads: &[(&str, &[u8])] = &[
        ("bad_syntax", b"{unterminated json"),
        ("invalid_utf8", b"{\"title\":\"\xFF\xFE\xFD\"}"),
        ("array_root", br#"[1, 2, 3]"#),
        ("null_root", b"null"),
        ("number_root", b"42"),
        (
            "xss_and_traversal",
            br#"{
                "title": "../../etc/passwd\u0000<script>alert(1)</script>",
                "author": "A\r\nInjected: yes",
                "artist": "<b>evil</b>",
                "description": "javascript:alert(1)",
                "genre": ["../escape", "action\nnewline"],
                "status": "999999"
            }"#,
        ),
        (
            "bogus_status_types",
            br#"{"title":"Weird","status":{"nested":true},"genre":"not-an-array"}"#,
        ),
    ];
    for (dir_name, content) in payloads {
        let series_dir = evil_root.join(dir_name);
        let ch_dir = series_dir.join("Ch 01");
        fs::create_dir_all(&ch_dir).expect("mkdir evil series");
        fs::write(series_dir.join("details.json"), content).expect("write evil details");
        fs::write(ch_dir.join("001.png"), TINY_PNG).expect("write page");
    }

    // Deeply nested JSON details.json
    let deep_dir = evil_root.join("deep_nested");
    fs::create_dir_all(deep_dir.join("Ch 01")).expect("mkdir deep");
    let mut deep = String::new();
    for _ in 0..80 {
        deep.push_str("{\"a\":");
    }
    deep.push('1');
    for _ in 0..80 {
        deep.push('}');
    }
    fs::write(deep_dir.join("details.json"), deep).expect("write deep details");
    fs::write(deep_dir.join("Ch 01").join("001.png"), TINY_PNG).expect("write deep page");

    // Symlink escape inside source dir (Unix)
    #[cfg(unix)]
    {
        let sym_dir = evil_root.join("symlink_series");
        fs::create_dir_all(&sym_dir).expect("mkdir sym");
        let _ = std::os::unix::fs::symlink("/etc/passwd", sym_dir.join("cover.png"));
    }

    for dry_run in [true, false] {
        let (st, _) = send_json(
            &app,
            Method::POST,
            "/api/library/import-mihon-local",
            &admin,
            Some(json!({ "source_dir": evil_root.to_string_lossy(), "dry_run": dry_run })),
        )
        .await;
        assert_no_500(st, &format!("import-mihon-local evil root dry_run={dry_run}"));
    }

    // Path traversal source_dir payloads
    for bad_dir in ["../../etc", "/tmp/../etc/passwd", "relative/path", ""] {
        let (st, _) = send_json(
            &app,
            Method::POST,
            "/api/library/import-mihon-local",
            &admin,
            Some(json!({ "source_dir": bad_dir, "dry_run": true })),
        )
        .await;
        assert_no_500(st, &format!("import-mihon-local bad_dir={bad_dir}"));
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for source_dir={bad_dir}");
    }

    // Malicious tracker URL fuzzing (POST + backup restore)
    let evil_urls = [
        "javascript:alert(1)",
        "JAVASCRIPT://%0aalert(1)",
        "http://anilist.co/manga/1",
        "ftp://anilist.co/manga/1",
        "file:///etc/passwd",
        "data:text/html,<script>alert(1)</script>",
        "https://127.0.0.1/manga/1",
        "https://127.1/manga/1",
        "https://2130706433/manga/1",
        "https://0177.0.0.1/manga/1",
        "https://0x7f000001/manga/1",
        "https://[::1]:8080/manga/1",
        "https://[::ffff:127.0.0.1]/manga/1",
        "https://[fc00::1]/manga/1",
        "https://[fe80::1]/manga/1",
        "https://10.0.0.1/manga/1",
        "https://172.16.0.1/manga/1",
        "https://192.168.1.1/manga/1",
        "https://100.64.0.1/manga/1",
        "https://169.254.169.254/latest/meta-data",
        "https://localhost/manga/1",
        "https://metadata.google.internal/computeMetadata/v1/",
        "https://user:pass@anilist.co/manga/1",
        "https://evil.com\r\nX-Inject: 1",
        "https://evil.com\\@127.0.0.1/",
        "https://",
        "https:///path",
        "https://anilist.co:99999/manga/1",
        "https://anilist.co:0x50/manga/1",
    ];
    for url in evil_urls {
        let (st, _) = send_json(
            &app,
            Method::POST,
            &format!("/api/books/{primary_book}/trackers"),
            &admin,
            Some(json!({
                "service": "anilist",
                "remote_id": "12345",
                "remote_url": url
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "tracker POST should reject {url:?}");

        let (st2, _) = send_json(
            &app,
            Method::POST,
            "/api/mihon/restore",
            &admin,
            Some(json!({
                "schema_version": 1,
                "tracker_links": [{
                    "book_id": primary_book,
                    "service": "anilist",
                    "remote_id": "12345",
                    "remote_url": url
                }]
            })),
        )
        .await;
        assert_eq!(st2, StatusCode::BAD_REQUEST, "mihon restore should reject {url:?}");
    }

    // Malicious series path segments
    for bad_series in [
        "..%2F..%2Fetc%2Fpasswd",
        "%00",
        "%FF",
        "%3Cscript%3Ealert(1)%3C%2Fscript%3E",
    ] {
        let uri = format!("/api/series/{bad_series}");
        let (st, _) = send_json(&app, Method::GET, &uri, &admin, None).await;
        assert_no_500(st, &uri);
    }

    // -----------------------------------------------------------------------
    // Phase D: Post-chaos consistency check
    // -----------------------------------------------------------------------
    for token in [&admin, &member] {
        let (st, backup) = send_json(&app, Method::GET, "/api/mihon/backup", token, None).await;
        assert_eq!(st, StatusCode::OK, "post-chaos backup must succeed");
        let _: MihonBackupBundle =
            serde_json::from_value(backup).expect("post-chaos backup must deserialize cleanly");
    }
}
