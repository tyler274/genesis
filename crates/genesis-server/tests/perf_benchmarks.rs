#![deny(warnings)]
//! Release-mode HTTP server benchmarks (DAB-1408).
//! Run with: `cargo test --release -p genesis-server --test perf_benchmarks --offline -- --ignored --nocapture`

use std::io::Cursor;
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use genesis_db::{Library, NewBook};
use genesis_formats::{
    Block, BlockKind, Chapter, Document, write_cbz_bytes, write_epub_bytes, write_epub_entry,
};
use genesis_server::{AppState, build_router};
use http_body_util::BodyExt as _;
use image::{ImageFormat, Rgba, RgbaImage};
use tempfile::TempDir;
use tower::ServiceExt as _;

fn percentile(sorted_us: &[u128], p: f64) -> f64 {
    if sorted_us.is_empty() {
        return 0.0;
    }
    let idx = ((sorted_us.len() - 1) as f64 * p).round() as usize;
    sorted_us[idx.min(sorted_us.len() - 1)] as f64 / 1000.0
}

fn summarize(label: &str, samples_us: &mut [u128]) {
    samples_us.sort_unstable();
    let mean_ms = samples_us.iter().copied().sum::<u128>() as f64 / (samples_us.len() as f64 * 1000.0);
    let p50 = percentile(samples_us, 0.50);
    let p95 = percentile(samples_us, 0.95);
    println!(
        "BENCH genesis_server.{label}: n={} mean={mean_ms:.3}ms p50={p50:.3}ms p95={p95:.3}ms",
        samples_us.len()
    );
}

fn encode_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    let img = RgbaImage::from_pixel(w, h, Rgba(rgba));
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .expect("encode png");
    out
}

fn build_epub_with_asset(chapters: usize, paras: usize, img_bytes: &[u8]) -> Vec<u8> {
    let mut chs = Vec::with_capacity(chapters);
    for ch in 0..chapters {
        let mut blocks = Vec::with_capacity(paras);
        for p in 0..paras {
            blocks.push(Block::new(
                format!("c{ch}:p{p}"),
                BlockKind::Paragraph,
                format!("c{ch}.xhtml"),
                format!("Chapter {ch} paragraph {p}: steady server caching benchmark prose."),
            ));
        }
        chs.push(Chapter::from_blocks(format!("Chapter {}", ch + 1), blocks));
    }
    let doc = Document::new("Server Bench Book", "Genesis Bench", chs);
    let base_epub = write_epub_bytes(&doc).expect("write epub");

    write_epub_entry(&base_epub, "OEBPS/images/fig.png", img_bytes).expect("embed asset")
}

async fn send_get(router: &Router, uri: &str) -> (StatusCode, usize) {
    let req = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .body(Body::empty())
        .expect("req");
    let resp = router.clone().oneshot(req).await.expect("resp");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    (status, bytes.len())
}

async fn setup_bench_server() -> (TempDir, Router, i64, i64) {
    let tmp = TempDir::new().expect("tempdir");
    let lib = Library::create(tmp.path().join("lib")).await.expect("create lib");

    let img = encode_png(128, 128, [40, 90, 180, 255]);
    let epub_path = tmp.path().join("bench.epub");
    std::fs::write(&epub_path, build_epub_with_asset(60, 25, &img)).expect("write epub");

    let mut epub_book = NewBook::new("Server Bench EPUB");
    epub_book.authors = vec!["Bench Author".into()];
    epub_book.format_files = vec![epub_path];
    let epub_rec = lib.add_book(epub_book).await.expect("add epub");

    let owned_pages: Vec<(String, Vec<u8>)> = (0..50)
        .map(|i| (format!("{i:03}.png"), img.clone()))
        .collect();
    let page_refs: Vec<(&str, &[u8])> = owned_pages
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_slice()))
        .collect();
    let cbz_path = tmp.path().join("bench.cbz");
    std::fs::write(&cbz_path, write_cbz_bytes(&page_refs, None).expect("write cbz"))
        .expect("save cbz");

    let mut cbz_book = NewBook::new("Server Bench CBZ");
    cbz_book.authors = vec!["Bench Artist".into()];
    cbz_book.format_files = vec![cbz_path];
    let cbz_rec = lib.add_book(cbz_book).await.expect("add cbz");

    let router = build_router(AppState::new(lib, "Genesis Bench"));
    (tmp, router, epub_rec.id, cbz_rec.id)
}

#[tokio::test]
async fn perf_smoke_server_endpoints() {
    let (_tmp, router, epub_id, cbz_id) = setup_bench_server().await;
    let (s1, _) = send_get(&router, &format!("/api/books/{epub_id}/chapters")).await;
    let (s2, _) = send_get(&router, &format!("/api/books/{epub_id}/assets/images/fig.png")).await;
    let (s3, _) = send_get(&router, &format!("/api/books/{cbz_id}/comic/manifest")).await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(s3, StatusCode::OK);
}

#[tokio::test]
#[ignore = "release-mode benchmark; run via scripts/run-perf-bench.sh"]
async fn bench_server_cold_vs_warm_routes() {
    let (_tmp, router, epub_id, cbz_id) = setup_bench_server().await;

    let ch_url = format!("/api/books/{epub_id}/chapters");
    let ch0_url = format!("/api/books/{epub_id}/chapters/0");
    let asset_url = format!("/api/books/{epub_id}/assets/images/fig.png");
    let manifest_url = format!("/api/books/{cbz_id}/comic/manifest");

    // Cold vs warm chapters
    let t0 = Instant::now();
    assert_eq!(send_get(&router, &ch_url).await.0, StatusCode::OK);
    println!("BENCH genesis_server.chapters_cold: {:.3}ms", t0.elapsed().as_secs_f64() * 1000.0);

    let mut ch_warm = Vec::with_capacity(20);
    for _ in 0..20 {
        let t = Instant::now();
        assert_eq!(send_get(&router, &ch0_url).await.0, StatusCode::OK);
        ch_warm.push(t.elapsed().as_micros());
    }
    summarize("chapter_content_warm", &mut ch_warm);

    // Assets (cold + 20 warm)
    let t_asset_cold = Instant::now();
    assert_eq!(send_get(&router, &asset_url).await.0, StatusCode::OK);
    println!(
        "BENCH genesis_server.asset_cold: {:.3}ms",
        t_asset_cold.elapsed().as_secs_f64() * 1000.0
    );
    let mut asset_samples = Vec::with_capacity(20);
    for _ in 0..20 {
        let t = Instant::now();
        assert_eq!(send_get(&router, &asset_url).await.0, StatusCode::OK);
        asset_samples.push(t.elapsed().as_micros());
    }
    summarize("asset_repeat_20", &mut asset_samples);

    // Comic manifest (cold + 20 warm)
    let t_man_cold = Instant::now();
    assert_eq!(send_get(&router, &manifest_url).await.0, StatusCode::OK);
    println!(
        "BENCH genesis_server.comic_manifest_cold: {:.3}ms",
        t_man_cold.elapsed().as_secs_f64() * 1000.0
    );
    let mut manifest_samples = Vec::with_capacity(20);
    for _ in 0..20 {
        let t = Instant::now();
        assert_eq!(send_get(&router, &manifest_url).await.0, StatusCode::OK);
        manifest_samples.push(t.elapsed().as_micros());
    }
    summarize("comic_manifest_repeat_20", &mut manifest_samples);

    // List books
    let mut list_samples = Vec::with_capacity(20);
    for _ in 0..20 {
        let t = Instant::now();
        assert_eq!(send_get(&router, "/api/books").await.0, StatusCode::OK);
        list_samples.push(t.elapsed().as_micros());
    }
    summarize("list_books_20", &mut list_samples);

    // Concurrent fan-out (singleflight check)
    let t_fan = Instant::now();
    let mut handles = Vec::with_capacity(8);
    for i in 0..8 {
        let r = router.clone();
        let url = format!("/api/books/{epub_id}/chapters/{i}");
        handles.push(tokio::spawn(async move { send_get(&r, &url).await.0 }));
    }
    for h in handles {
        assert_eq!(h.await.expect("join"), StatusCode::OK);
    }
    println!(
        "BENCH genesis_server.chapters_concurrent_8: {:.3}ms",
        t_fan.elapsed().as_secs_f64() * 1000.0
    );
}
