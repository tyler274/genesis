#![deny(warnings)]
//! Offline integration tests for Wave 13B AI Book Research, Cover Generation,
//! Preview Serving (with path traversal guards), Cover Apply + EPUB Polish,
//! and Library Gap Enrichment routes.

use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use calibre_db::{Library, NewBook};
use calibre_formats::{
    Block, BlockKind, BookFormat, Chapter, Document, extract_cover_bytes, write_epub_file,
};
use calibre_server::auth_db::AuthDb;
use calibre_server::research_api::ResearchState;
use calibre_server::{AppState, build_router};
use calibre_studio::{
    AiCoverStudio, BookMetadataSnapshot, BookResearchBackend, BookResearchResult, CoverArtBrief,
    CoverGenBackendChoice, CoverGenRequest, CoverStylePreset, ExternalBookFacts,
    QWEN4_UNCENSORED_OLLAMA_TAG, ResearchApplySelection, StudioError, SvgCoverBackend,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;
use voicebox_core::async_trait;

struct MockResearcher {
    captured_snapshots: Arc<Mutex<Vec<BookMetadataSnapshot>>>,
}

#[async_trait]
impl BookResearchBackend for MockResearcher {
    async fn research(
        &self,
        snapshot: &BookMetadataSnapshot,
        _external_facts: Option<&ExternalBookFacts>,
    ) -> Result<BookResearchResult, StudioError> {
        self.captured_snapshots
            .lock()
            .expect("captured lock")
            .push(snapshot.clone());
        Ok(BookResearchResult {
            title: Some(format!("{} (Researched Title)", snapshot.title)),
            authors: vec!["Ada Lovelace".to_string()],
            series: Some("Beacon Chronicles".to_string()),
            series_index: Some(1.0),
            pub_year: Some(2024),
            publisher: Some("Meridian Press".to_string()),
            isbn_candidates: vec!["9780143127796".to_string()],
            language: Some("eng".to_string()),
            synopsis: Some(
                "A spoiler-free maritime mystery following a coastal archivist who charts impossible radio signals across northern waters."
                    .to_string(),
            ),
            tags: vec!["mystery".to_string(), "maritime".to_string()],
            genres: vec!["Literary Mystery".to_string()],
            themes: vec!["memory".to_string(), "navigation".to_string()],
            key_characters: Vec::new(),
            literary_context: Some("Contemporary atmospheric coastal fiction.".to_string()),
            related_books: Vec::new(),
            cover_art_brief: CoverArtBrief {
                visual_prompt: "Solitary stone lighthouse beam piercing twilight fog over dark northern waves".to_string(),
                negative_prompt: "text, watermark".to_string(),
                art_style: "classic editorial".to_string(),
                palette_hex: vec![
                    "#10253A".to_string(),
                    "#2D5A7B".to_string(),
                    "#E8DEC8".to_string(),
                    "#D4A14A".to_string(),
                ],
                composition: "centered vertical symmetry".to_string(),
                focal_motif: "lighthouse lantern".to_string(),
                typography_style: "refined serif".to_string(),
            },
            confidence: BTreeMap::from([("synopsis".to_string(), 0.94)]),
            provenance: BTreeMap::new(),
            model_used: QWEN4_UNCENSORED_OLLAMA_TAG.to_string(),
        })
    }
}

struct MockSvgCover;

#[async_trait]
impl SvgCoverBackend for MockSvgCover {
    async fn generate_svg(
        &self,
        _req: &CoverGenRequest,
        _prompt: &str,
        _idx: u8,
        _seed: u64,
    ) -> Result<String, StudioError> {
        Ok(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 600 900"><script>alert(1)</script><rect width="600" height="900" fill="#10253A"/><circle cx="300" cy="420" r="90" fill="#D4A14A"/></svg>"##.to_string())
    }
}

struct Fixture {
    _dir: TempDir,
    lib_dir: std::path::PathBuf,
    state_dir: std::path::PathBuf,
    router: Router,
    incomplete_id: i64,
    complete_id: i64,
    captured: Arc<Mutex<Vec<BookMetadataSnapshot>>>,
}

async fn setup_fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let lib_dir = dir.path().join("lib");
    let src_dir = dir.path().join("src");
    let state_dir = dir.path().join("state");
    fs::create_dir_all(&src_dir).expect("src");
    fs::create_dir_all(&state_dir).expect("state");

    let library = Library::create(&lib_dir).await.expect("create library");

    let epub_path = src_dir.join("beacon.epub");
    let doc = Document::new(
        "The Salt Beacon",
        "epub",
        vec![Chapter::from_blocks(
            "Chapter 1",
            vec![Block::new(
                "b1",
                BlockKind::Paragraph,
                "ch1.xhtml#0",
                "The brass lantern flickered above the winter harbor while fog swallowed the breakwater.",
            )],
        )],
    );
    write_epub_file(&doc, &epub_path).expect("write epub");

    let incomplete = library
        .add_book(NewBook {
            title: "The Salt Beacon".to_string(),
            authors: vec!["Clara Vance".to_string()],
            format_files: vec![epub_path],
            ..Default::default()
        })
        .await
        .expect("add incomplete book");

    let complete = library
        .add_book(NewBook {
            title: "Complete Almanac".to_string(),
            authors: vec!["M. Sterling".to_string()],
            series: Some("Reference".to_string()),
            publisher: Some("Harbor Press".to_string()),
            comments: Some(
                "A thorough and well-documented compendium of coastal tides, wind charts, and harbor signal codes across the Atlantic seaboard."
                    .to_string(),
            ),
            tags: vec!["reference".to_string(), "maritime".to_string()],
            identifiers: BTreeMap::from([("isbn".to_string(), "9780000000001".to_string())]),
            ..Default::default()
        })
        .await
        .expect("add complete book");
    // Give the complete book a real publication year and cover so it has zero metadata gaps.
    {
        use sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait};
        let row = calibre_db::entities::books::Entity::find_by_id(complete.id)
            .one(library.db())
            .await
            .expect("query complete book")
            .expect("complete book row");
        let mut active: calibre_db::entities::books::ActiveModel = row.into();
        active.pubdate = Set(Some("2022-06-15T00:00:00+00:00".to_string()));
        active.update(library.db()).await.expect("update pubdate");
    }
    library
        .set_cover_bytes(complete.id, b"\xFF\xD8\xFF\xE0mock-jpeg")
        .await
        .expect("set complete cover");

    let auth_db = Arc::new(AuthDb::open(&state_dir.join("auth.db")).await.expect("auth db"));
    let captured = Arc::new(Mutex::new(Vec::new()));
    let research_state = Arc::new(
        ResearchState::new()
            .with_research_backend(Arc::new(MockResearcher {
                captured_snapshots: Arc::clone(&captured),
            }))
            .with_cover_generator(Arc::new(AiCoverStudio::new(None, Some(Arc::new(MockSvgCover))))),
    );

    let state = AppState::new(library, "Research Test Library")
        .with_state_dir(Some(state_dir.clone()))
        .with_auth_db(auth_db)
        .with_auth_required(true)
        .with_research_state(research_state);

    Fixture {
        _dir: dir,
        lib_dir,
        state_dir,
        router: build_router(state),
        incomplete_id: incomplete.id,
        complete_id: complete.id,
        captured,
    }
}

async fn send(router: &Router, req: Request<Body>) -> (StatusCode, String, Vec<u8>) {
    let resp = router.clone().oneshot(req).await.expect("router oneshot");
    let status = resp.status();
    let ct = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes().to_vec();
    (status, ct, bytes)
}

async fn register_bearer(router: &Router) -> String {
    let body = serde_json::to_vec(&json!({
        "username": "research-admin",
        "password": "strong-test-password"
    }))
    .unwrap();
    let (status, _, bytes) = send(
        router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/auth/register")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let val: Value = serde_json::from_slice(&bytes).unwrap();
    format!("Bearer {}", val["token"].as_str().unwrap())
}

#[tokio::test]
async fn all_research_and_cover_routes_require_auth() {
    let fx = setup_fixture().await;
    let id = fx.incomplete_id;
    let routes = [
        (Method::GET, format!("/api/books/{id}/gaps")),
        (Method::POST, format!("/api/books/{id}/research")),
        (Method::POST, format!("/api/books/{id}/research/apply")),
        (Method::POST, format!("/api/books/{id}/cover/generate")),
        (Method::GET, format!("/api/books/{id}/cover/candidates/proc-1-0")),
        (Method::POST, format!("/api/books/{id}/cover/apply")),
        (Method::POST, "/api/library/enrich-gaps".to_string()),
    ];
    for (method, uri) in routes {
        let (status, _, _) = send(
            &fx.router,
            Request::builder()
                .method(method)
                .uri(&uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "route {uri} must require auth");
    }
}

#[tokio::test]
async fn research_apply_overwrite_protection_and_polish_work_offline() {
    let fx = setup_fixture().await;
    let auth = register_bearer(&fx.router).await;
    let id = fx.incomplete_id;

    // 1. Gap report flags missing synopsis, tags, series, publisher, ISBN, cover.
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .uri(format!("/api/books/{id}/gaps"))
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let gaps: Value = serde_json::from_slice(&body).unwrap();
    let gap_list = gaps["gaps"].as_array().unwrap();
    assert!(gap_list.iter().any(|v| v == "missing_synopsis"));
    assert!(gap_list.iter().any(|v| v == "missing_cover"));
    assert!(gaps["completeness_score"].as_f64().unwrap() < 0.5);

    // 2. Research extracts EPUB excerpt and returns diff.
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/books/{id}/research"))
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let res: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(res["book_id"], id);
    assert!(res["diff"].as_array().unwrap().len() >= 5);
    let captured = fx.captured.lock().unwrap().clone();
    assert!(
        captured[0]
            .excerpt
            .as_deref()
            .unwrap_or("")
            .contains("brass lantern flickered"),
        "research snapshot must include extracted EPUB excerpt"
    );

    // 3. Apply with overwrite_existing=false keeps existing title/authors untouched while filling gaps + polishing EPUB.
    let apply_body = serde_json::to_vec(&json!({
        "research": res["research"],
        "selection": ResearchApplySelection {
            title: true,
            authors: true,
            series: true,
            publisher: true,
            pub_year: true,
            isbn: true,
            language: true,
            synopsis: true,
            tags: true,
            overwrite_existing: false,
            polish_epub: true,
        }
    }))
    .unwrap();
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/books/{id}/research/apply"))
            .header(header::AUTHORIZATION, &auth)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(apply_body))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let applied: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(applied["book"]["title"], "The Salt Beacon", "overwrite=false must keep title");
    assert_eq!(applied["book"]["authors"][0], "Clara Vance", "overwrite=false must keep authors");
    assert_eq!(applied["book"]["series"], "Beacon Chronicles");
    assert_eq!(applied["book"]["publisher"], "Meridian Press");
    assert_eq!(applied["polished_epub"], true);
    let skipped: Vec<&str> = applied["skipped_fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(skipped.contains(&"title"));
    assert!(skipped.contains(&"authors"));

    // 4. Apply with overwrite_existing=true updates title and authors.
    let overwrite_body = serde_json::to_vec(&json!({
        "research": res["research"],
        "selection": {
            "title": true,
            "authors": true,
            "overwrite_existing": true,
            "polish_epub": false
        }
    }))
    .unwrap();
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/books/{id}/research/apply"))
            .header(header::AUTHORIZATION, &auth)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(overwrite_body))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ow: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(ow["book"]["title"], "The Salt Beacon (Researched Title)");
    assert_eq!(ow["book"]["authors"][0], "Ada Lovelace");
}

#[tokio::test]
async fn cover_generate_preview_traversal_guard_apply_and_epub_polish() {
    let fx = setup_fixture().await;
    let auth = register_bearer(&fx.router).await;
    let id = fx.incomplete_id;

    // 1. Procedural cover generation (2 candidates) with rich alt_text.
    let gen_body = serde_json::to_vec(&json!({
        "style": CoverStylePreset::ClassicEditorial,
        "backend": CoverGenBackendChoice::Procedural,
        "count": 2,
        "seed": 42,
        "brief": {
            "visual_prompt": "Lighthouse over sea",
            "negative_prompt": "text",
            "art_style": "editorial",
            "palette_hex": ["#10253A", "#D4A14A"],
            "composition": "centered symmetry",
            "focal_motif": "lighthouse lantern",
            "typography_style": "serif"
        }
    }))
    .unwrap();
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/books/{id}/cover/generate"))
            .header(header::AUTHORIZATION, &auth)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(gen_body))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let gen_json: Value = serde_json::from_slice(&body).unwrap();
    let cands = gen_json["candidates"].as_array().unwrap();
    assert_eq!(cands.len(), 2);
    let c0 = &cands[0];
    let cid = c0["candidate_id"].as_str().unwrap();
    let preview_url = c0["preview_url"].as_str().unwrap();
    let svg_preview_url = c0["svg_preview_url"].as_str().unwrap();
    let alt_text = c0["alt_text"].as_str().unwrap();
    assert!(alt_text.contains("The Salt Beacon") && alt_text.contains("Classic Editorial"));

    // 2. Preview JPEG serving + SVG serving.
    let (status, ct, jpg_bytes) = send(
        &fx.router,
        Request::builder()
            .uri(preview_url)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ct, "image/jpeg");
    assert_eq!(&jpg_bytes[..3], &[0xFF, 0xD8, 0xFF]);

    let (status, ct, svg_bytes) = send(
        &fx.router,
        Request::builder()
            .uri(svg_preview_url)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(ct.starts_with("image/svg+xml"));
    assert!(String::from_utf8_lossy(&svg_bytes).contains("<svg"));

    // 3. Mock LLM SVG backend sanitizes <script> and populates alt_text.
    let svg_req = serde_json::to_vec(&json!({
        "style": CoverStylePreset::ArtDeco,
        "backend": CoverGenBackendChoice::LlmSvg,
        "count": 1
    }))
    .unwrap();
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/books/{id}/cover/generate"))
            .header(header::AUTHORIZATION, &auth)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(svg_req))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let svg_gen: Value = serde_json::from_slice(&body).unwrap();
    let svg_cand = &svg_gen["candidates"][0];
    assert!(!svg_cand["svg_source"].as_str().unwrap().contains("<script"));
    assert!(svg_cand["alt_text"].as_str().unwrap().contains("Art Deco"));

    // 4. Path traversal rejected.
    let (status, _, _) = send(
        &fx.router,
        Request::builder()
            .uri(format!("/api/books/{id}/cover/candidates/..%2F..%2Fauth.db"))
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 5. Apply cover -> sets has_cover=true, writes cover.jpg + cover_alt_text.txt, polishes EPUB.
    let apply_body = serde_json::to_vec(&json!({
        "candidate_id": cid,
        "polish_epub": true
    }))
    .unwrap();
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/books/{id}/cover/apply"))
            .header(header::AUTHORIZATION, &auth)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(apply_body))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let apply_res: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(apply_res["has_cover"], true);
    assert_eq!(apply_res["polished_epub"], true);
    assert_eq!(apply_res["alt_text"].as_str().unwrap(), alt_text);

    let lib = Library::open(&fx.lib_dir).await.expect("reopen lib");
    let book = lib.get_book(id).await.expect("get book");
    assert!(book.has_cover);
    let book_dir = fx.lib_dir.join(&book.path);
    assert!(book_dir.join("cover.jpg").is_file());
    let stored_alt = fs::read_to_string(book_dir.join("cover_alt_text.txt")).expect("alt file");
    assert_eq!(stored_alt, alt_text);
    assert!(fx.state_dir.join(format!("cover_candidates/{id}/applied_alt_text.txt")).is_file());

    let epub_bytes = fs::read(&book.formats[0].path).expect("read polished epub");
    let embedded = extract_cover_bytes(&epub_bytes, BookFormat::Epub).expect("extract embedded cover");
    assert!(embedded.is_some(), "polished EPUB must contain embedded cover");
}

#[tokio::test]
async fn library_enrich_gaps_scans_and_enriches_respecting_vram_policy() {
    let fx = setup_fixture().await;
    let auth = register_bearer(&fx.router).await;

    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/library/enrich-gaps")
            .header(header::AUTHORIZATION, &auth)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({ "apply": true, "polish_epub": false })).unwrap(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let res: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(res["scanned"], 2);
    assert_eq!(res["gaps_found"], 1);
    assert_eq!(res["enriched"], 1);
    assert_eq!(res["keep_alive"], "15m");

    let books = res["books"].as_array().unwrap();
    let complete_entry = books.iter().find(|b| b["book_id"] == fx.complete_id).unwrap();
    assert_eq!(complete_entry["enriched"], false);
    assert!(complete_entry["gaps"].as_array().unwrap().is_empty());

    let inc_entry = books.iter().find(|b| b["book_id"] == fx.incomplete_id).unwrap();
    assert_eq!(inc_entry["enriched"], true);
    assert!(!inc_entry["applied_fields"].as_array().unwrap().is_empty());
}
