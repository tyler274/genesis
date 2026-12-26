#![deny(warnings)]
//! Release-mode SQLite library benchmarks (DAB-1408).
//! Run with: `cargo test --release -p genesis-db --test perf_benchmarks --offline -- --ignored --nocapture`

use std::collections::BTreeMap;
use std::time::Instant;

use genesis_db::{Library, NewBook};
use tempfile::TempDir;

const BOOK_COUNT: usize = 500;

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
        "BENCH genesis_db.{label}: n={} mean={mean_ms:.3}ms p50={p50:.3}ms p95={p95:.3}ms",
        samples_us.len()
    );
}

async fn seed_library(count: usize) -> (TempDir, Library, Vec<i64>) {
    let tmp = TempDir::new().expect("tempdir");
    let lib = Library::create(tmp.path().join("bench-lib"))
        .await
        .expect("create lib");
    let mut ids = Vec::with_capacity(count);
    for i in 0..count {
        let mut book = NewBook {
            title: format!("Chronicle Volume {i:04}"),
            authors: vec![format!("Author {i:04}")],
            tags: vec![
                format!("tag-{:03}", i % 200),
                format!("genre-{:02}", i % 25),
            ],
            series: Some(format!("Series {:03}", i % 150)),
            series_index: Some((i % 12 + 1) as f64),
            publisher: Some(format!("Press {:03}", i % 100)),
            comments: Some(format!("Synthetic benchmark description for book {i}.")),
            rating: Some(((i % 5) + 1) as i64 * 2),
            languages: vec![match i % 5 {
                0 => "eng",
                1 => "jpn",
                2 => "fra",
                3 => "deu",
                _ => "spa",
            }
            .to_string()],
            identifiers: BTreeMap::new(),
            format_files: Vec::new(),
        };
        book.identifiers.insert("isbn".to_string(), format!("978000000{i:04}"));
        let rec = lib.add_book(book).await.expect("add book");
        ids.push(rec.id);
    }
    (tmp, lib, ids)
}

#[tokio::test]
async fn perf_smoke_hydrate_returns_expected_book() {
    let (_tmp, lib, ids) = seed_library(3).await;
    let book = lib.get_book(ids[1]).await.expect("get_book");
    assert_eq!(book.title, "Chronicle Volume 0001");
    assert_eq!(book.authors, vec!["Author 0001"]);
}

#[tokio::test]
#[ignore = "release-mode benchmark; run via scripts/run-perf-bench.sh"]
async fn bench_500_book_library() {
    let (_tmp, lib, ids) = seed_library(BOOK_COUNT).await;

    // Warm one call to avoid cold statement cache skew.
    let _ = lib.get_book(ids[0]).await.expect("warmup");

    let mut get_samples = Vec::with_capacity(50);
    for i in 0..50 {
        let id = ids[(i * 9) % ids.len()];
        let t0 = Instant::now();
        let rec = lib.get_book(id).await.expect("get_book");
        assert!(!rec.authors.is_empty());
        get_samples.push(t0.elapsed().as_micros());
    }
    summarize("get_book_500", &mut get_samples);

    let mut list_samples = Vec::with_capacity(10);
    for _ in 0..10 {
        let t0 = Instant::now();
        let all = lib.list_books().await.expect("list_books");
        assert_eq!(all.len(), BOOK_COUNT);
        list_samples.push(t0.elapsed().as_micros());
    }
    summarize("list_books_500", &mut list_samples);

    let queries = [
        "title:Chronicle",
        "author:\"Author 0123\"",
        "tag:genre-05",
        "series:\"Series 012\"",
    ];
    let mut search_samples = Vec::with_capacity(20);
    for i in 0..20 {
        let q = queries[i % queries.len()];
        let t0 = Instant::now();
        let hits = lib.search(q).await.expect("search");
        assert!(!hits.is_empty(), "query={q}");
        search_samples.push(t0.elapsed().as_micros());
    }
    summarize("search_500", &mut search_samples);
}
