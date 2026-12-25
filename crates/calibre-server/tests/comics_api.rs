#![deny(warnings)]
//! Integration tests for M45.2 comic archive endpoints, Mihon server-side image
//! pipeline (auto-crop, wide-page split, thumbnails), MIME types, and CBZ upload
//! `ComicInfo.xml` auto-ingestion.

use std::io::Cursor;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use calibre_db::{BookRecord, Library};
use calibre_formats::{ComicInfoMetadata, write_cbz_bytes};
use calibre_server::auth_db::AuthDb;
use calibre_server::comics_api::ComicManifestResponse;
use calibre_server::mime::mime_for_format;
use calibre_server::{AppState, build_router};
use http_body_util::BodyExt;
use image::{ImageFormat, Rgba, RgbaImage};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

fn encode_png(img: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .expect("encode png");
    out
}

fn solid_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let img = RgbaImage::from_pixel(width, height, Rgba(rgba));
    encode_png(&img)
}

fn bordered_png(width: u32, height: u32, border: u32, border_rgba: [u8; 4], inner_rgba: [u8; 4]) -> Vec<u8> {
    let mut img = RgbaImage::from_pixel(width, height, Rgba(border_rgba));
    for y in border..height.saturating_sub(border) {
        for x in border..width.saturating_sub(border) {
            img.put_pixel(x, y, Rgba(inner_rgba));
        }
    }
    encode_png(&img)
}

fn split_color_landscape_png(width: u32, height: u32) -> Vec<u8> {
    let mut img = RgbaImage::new(width, height);
    let mid = width / 2;
    for y in 0..height {
        for x in 0..width {
            if x < mid {
                img.put_pixel(x, y, Rgba([220, 40, 40, 255]));
            } else {
                img.put_pixel(x, y, Rgba([40, 80, 220, 255]));
            }
        }
    }
    encode_png(&img)
}

fn decode_dims(bytes: &[u8]) -> (u32, u32) {
    let img = image::load_from_memory(bytes).expect("decode image");
    (img.width(), img.height())
}

async fn upload_cbz(router: &axum::Router, payload: Value) -> BookRecord {
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/books")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .expect("build upload req");
    let resp = router.clone().oneshot(req).await.expect("upload response");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = resp.into_body().collect().await.expect("body").to_bytes();
    serde_json::from_slice(&body).expect("parse BookRecord")
}

#[test]
fn mime_types_include_cbt_and_cb7() {
    assert_eq!(mime_for_format("cbt"), "application/vnd.comicbook+tar");
    assert_eq!(mime_for_format("CBT"), "application/vnd.comicbook+tar");
    assert_eq!(mime_for_format("cb7"), "application/x-cb7");
    assert_eq!(mime_for_format("CB7"), "application/x-cb7");
    assert_eq!(mime_for_format("cbz"), "application/vnd.comicbook+zip");
    assert_eq!(mime_for_format("cbr"), "application/vnd.comicbook-rar");
}

#[tokio::test]
async fn comic_upload_manifest_series_nav_and_rtl() {
    let tmp = TempDir::new().expect("tempdir");
    let lib = Library::create(tmp.path().join("lib")).await.expect("create lib");
    let router = build_router(AppState::new(lib, "Comic Test"));

    let p0 = bordered_png(400, 600, 32, [250, 250, 250, 255], [30, 120, 200, 255]);
    let p1 = split_color_landscape_png(800, 400);
    let p2 = solid_png(200, 700, [40, 40, 180, 255]); // tall strip (700 >= 200*3)

    let vol1_info = ComicInfoMetadata {
        title: Some("Skyward Blade Vol. 1".into()),
        series: Some("Skyward Blade".into()),
        number: Some("1".into()),
        writer: Some("Akira Sato".into()),
        penciller: Some("Mina Chen".into()),
        publisher: Some("North Press".into()),
        summary: Some("An exiled smith forges a blade from fallen starlight.".into()),
        tags: Some("manga, fantasy, action".into()),
        language_iso: Some("ja".into()),
        manga: Some("YesAndRightToLeft".into()),
        ..Default::default()
    };
    let vol1_cbz = write_cbz_bytes(
        &[("001.png", &p0), ("002.png", &p1), ("003.png", &p2)],
        Some(&vol1_info),
    )
    .expect("write vol1 cbz");

    let vol1 = upload_cbz(
        &router,
        json!({
            "format": "CBZ",
            "content_base64": BASE64_STD.encode(&vol1_cbz),
        }),
    )
    .await;

    // Verify ComicInfo.xml metadata + cover were auto-ingested.
    assert_eq!(vol1.title, "Skyward Blade Vol. 1");
    assert_eq!(vol1.series.as_deref(), Some("Skyward Blade"));
    assert!((vol1.series_index - 1.0).abs() < 1e-6);
    assert_eq!(vol1.authors, vec!["Akira Sato", "Mina Chen"]);
    assert_eq!(vol1.publisher.as_deref(), Some("North Press"));
    assert_eq!(
        vol1.comments.as_deref(),
        Some("An exiled smith forges a blade from fallen starlight.")
    );
    assert_eq!(vol1.tags, vec!["manga", "fantasy", "action"]);
    assert_eq!(vol1.languages, vec!["ja"]);
    assert!(vol1.has_cover);

    // Upload Vol. 2 with explicit title override.
    let tall_a = solid_png(200, 800, [10, 150, 90, 255]);
    let tall_b = solid_png(200, 900, [20, 100, 180, 255]);
    let vol2_info = ComicInfoMetadata {
        title: Some("Original Title Should Be Overridden".into()),
        series: Some("Skyward Blade".into()),
        number: Some("2".into()),
        manga: Some("Yes".into()),
        ..Default::default()
    };
    let vol2_cbz = write_cbz_bytes(
        &[("001.png", &tall_a), ("002.png", &tall_b)],
        Some(&vol2_info),
    )
    .expect("write vol2 cbz");

    let vol2 = upload_cbz(
        &router,
        json!({
            "title": "Skyward Blade Vol. 2 (Special)",
            "format": "CBZ",
            "content_base64": BASE64_STD.encode(&vol2_cbz),
        }),
    )
    .await;
    assert_eq!(vol2.title, "Skyward Blade Vol. 2 (Special)");
    assert_eq!(vol2.series.as_deref(), Some("Skyward Blade"));
    assert!((vol2.series_index - 2.0).abs() < 1e-6);

    // Cover endpoint serves ingested cover.
    let cover_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/books/{}/cover", vol1.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("cover resp");
    assert_eq!(cover_resp.status(), StatusCode::OK);

    // Manifest for Vol. 1: RTL, 3 pages, aspect ratios, landscape + tall_strip flags, series_nav.
    let resp1 = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/books/{}/comic/manifest", vol1.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("vol1 manifest");
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1 = resp1.into_body().collect().await.unwrap().to_bytes();
    let m1: ComicManifestResponse = serde_json::from_slice(&body1).expect("parse vol1 manifest");

    assert_eq!(m1.book_id, vol1.id);
    assert_eq!(m1.format, "CBZ");
    assert_eq!(m1.page_count, 3);
    assert_eq!(m1.reading_direction, "rtl");
    assert!(!m1.is_webtoon_hint); // only 1/3 tall strip

    assert_eq!(m1.pages[0].width, Some(400));
    assert_eq!(m1.pages[0].height, Some(600));
    assert_eq!(m1.pages[0].aspect_ratio, Some(0.667));
    assert!(!m1.pages[0].is_landscape);
    assert!(!m1.pages[0].is_tall_strip);

    assert_eq!(m1.pages[1].width, Some(800));
    assert_eq!(m1.pages[1].height, Some(400));
    assert_eq!(m1.pages[1].aspect_ratio, Some(2.0));
    assert!(m1.pages[1].is_landscape);
    assert!(!m1.pages[1].is_tall_strip);

    assert!(m1.pages[2].is_tall_strip);

    let nav1 = m1.series_nav.expect("vol1 series_nav");
    assert_eq!(nav1.series_name, "Skyward Blade");
    assert_eq!(nav1.prev_book_id, None);
    assert_eq!(nav1.next_book_id, Some(vol2.id));
    assert_eq!(nav1.volume_label, "Vol. 1");

    // Manifest for Vol. 2: webtoon hint true (2/2 tall strips), prev_book_id points to Vol. 1.
    let resp2 = router
        .oneshot(
            Request::builder()
                .uri(format!("/api/books/{}/comic/manifest", vol2.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("vol2 manifest");
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2 = resp2.into_body().collect().await.unwrap().to_bytes();
    let m2: ComicManifestResponse = serde_json::from_slice(&body2).expect("parse vol2 manifest");
    assert!(m2.is_webtoon_hint);
    let nav2 = m2.series_nav.expect("vol2 series_nav");
    assert_eq!(nav2.prev_book_id, Some(vol1.id));
    assert_eq!(nav2.next_book_id, None);
    assert_eq!(nav2.volume_label, "Vol. 2");
}

#[tokio::test]
async fn comic_page_pipeline_etag_crop_split_thumb_and_errors() {
    let tmp = TempDir::new().expect("tempdir");
    let lib = Library::create(tmp.path().join("lib")).await.expect("create lib");
    let router = build_router(AppState::new(lib, "Comic Pipeline"));

    let white_bordered = bordered_png(400, 600, 32, [252, 252, 252, 255], [20, 90, 180, 255]);
    let black_bordered = bordered_png(400, 600, 24, [5, 5, 5, 255], [200, 120, 40, 255]);
    let solid_white = solid_png(300, 400, [255, 255, 255, 255]);
    let solid_black = solid_png(300, 400, [0, 0, 0, 255]);
    let tiny_center = bordered_png(400, 400, 180, [255, 255, 255, 255], [10, 20, 30, 255]);
    let landscape = split_color_landscape_png(800, 400);

    let cbz = write_cbz_bytes(
        &[
            ("001.png", &white_bordered),
            ("002.png", &black_bordered),
            ("003.png", &solid_white),
            ("004.png", &solid_black),
            ("005.png", &tiny_center),
            ("006.png", &landscape),
        ],
        None,
    )
    .expect("write cbz");

    let book = upload_cbz(
        &router,
        json!({
            "title": "Pipeline Test",
            "format": "CBZ",
            "content_base64": BASE64_STD.encode(&cbz),
        }),
    )
    .await;

    // Raw page fetch + headers + ETag / If-None-Match -> 304.
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/books/{}/comic/pages/0", book.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("page 0");
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok()),
        Some("sandbox")
    );
    assert_eq!(
        resp.headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        resp.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("private, max-age=3600")
    );
    let etag = resp
        .headers()
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .expect("ETag header")
        .to_string();
    assert!(etag.starts_with('"') && etag.ends_with('"'));
    let raw_bytes = resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(decode_dims(&raw_bytes), (400, 600));

    let resp_304 = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/books/{}/comic/pages/0", book.id))
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("page 0 304");
    assert_eq!(resp_304.status(), StatusCode::NOT_MODIFIED);

    // ?thumb=1 shrinks width to <= 240.
    let thumb_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/books/{}/comic/pages/0?thumb=1", book.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("thumb resp");
    assert_eq!(thumb_resp.status(), StatusCode::OK);
    let thumb_etag = thumb_resp
        .headers()
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    assert_ne!(thumb_etag, etag);
    let thumb_bytes = thumb_resp.into_body().collect().await.unwrap().to_bytes();
    let (tw, th) = decode_dims(&thumb_bytes);
    assert!(tw <= 240 && tw > 0);
    assert_eq!(th, 360);

    // ?crop=1 trims white border (page 0) and black border (page 1).
    let crop_white_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/books/{}/comic/pages/0?crop=1", book.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("crop white");
    assert_eq!(crop_white_resp.status(), StatusCode::OK);
    let (cw, ch) = decode_dims(&crop_white_resp.into_body().collect().await.unwrap().to_bytes());
    assert_eq!((cw, ch), (336, 536));
    assert!(cw < 400 && ch < 600);

    let crop_black_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/books/{}/comic/pages/1?crop=1", book.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("crop black");
    assert_eq!(crop_black_resp.status(), StatusCode::OK);
    let (bw, bh) = decode_dims(&crop_black_resp.into_body().collect().await.unwrap().to_bytes());
    assert_eq!((bw, bh), (352, 552));

    // Safeguards: solid white (page 2), solid black (page 3), and <50% content (page 4) stay intact.
    for idx in [2usize, 3, 4] {
        let r = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/books/{}/comic/pages/{idx}?crop=1", book.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("safeguard crop");
        assert_eq!(r.status(), StatusCode::OK);
        let expected = if idx == 4 { (400, 400) } else { (300, 400) };
        let got = decode_dims(&r.into_body().collect().await.unwrap().to_bytes());
        assert_eq!(got, expected, "crop safeguard failed for page {idx}");
    }

    // ?split=left and ?split=right halve landscape page (page 5: 800x400).
    let left_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/books/{}/comic/pages/5?split=left", book.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("split left");
    assert_eq!(left_resp.status(), StatusCode::OK);
    let left_bytes = left_resp.into_body().collect().await.unwrap().to_bytes();
    let left_img = image::load_from_memory(&left_bytes).unwrap().to_rgba8();
    assert_eq!((left_img.width(), left_img.height()), (400, 400));
    assert!(left_img.get_pixel(10, 10)[0] > 180, "left half should be red");

    let right_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/books/{}/comic/pages/5?split=right", book.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("split right");
    assert_eq!(right_resp.status(), StatusCode::OK);
    let right_bytes = right_resp.into_body().collect().await.unwrap().to_bytes();
    let right_img = image::load_from_memory(&right_bytes).unwrap().to_rgba8();
    assert_eq!((right_img.width(), right_img.height()), (400, 400));
    assert!(right_img.get_pixel(10, 10)[2] > 180, "right half should be blue");

    // Portrait page split returns portrait image unchanged.
    let portrait_split_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/books/{}/comic/pages/0?split=left", book.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("portrait split");
    assert_eq!(portrait_split_resp.status(), StatusCode::OK);
    assert_eq!(
        decode_dims(&portrait_split_resp.into_body().collect().await.unwrap().to_bytes()),
        (400, 600)
    );

    // Out-of-range page index -> 404.
    let oob_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/books/{}/comic/pages/99", book.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("oob page");
    assert_eq!(oob_resp.status(), StatusCode::NOT_FOUND);

    // Invalid split param -> 400.
    let bad_split_resp = router
        .oneshot(
            Request::builder()
                .uri(format!("/api/books/{}/comic/pages/5?split=middle", book.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("bad split");
    assert_eq!(bad_split_resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn comic_endpoints_require_auth_when_auth_enabled() {
    let tmp = TempDir::new().expect("tempdir");
    let lib = Library::create(tmp.path().join("lib")).await.expect("create lib");
    let auth_db = Arc::new(AuthDb::open(&tmp.path().join("auth.db")).await.expect("auth db"));
    let router = build_router(
        AppState::new(lib, "Protected Comics")
            .with_auth_db(auth_db)
            .with_auth_required(true),
    );

    for uri in ["/api/books/1/comic/manifest", "/api/books/1/comic/pages/0"] {
        let resp = router
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .expect("unauth request");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "expected 401 for {uri}");
    }
}
