#![deny(warnings)]
//! M44 Wave 2.5 / DAB-1320 / M44.4:
//! Desktop embedded loopback end-to-end workflow test and concurrent chaos monkey suite.
//!
//! Boots the exact `calibre_tauri_lib::desktop::EmbeddedServerHandle::start(...)` path
//! (`AuthDb`, `auth_required = false`, desktop loopback CORS middleware) and drives real
//! loopback HTTP requests with `Origin: http://tauri.localhost`.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use calibre_db::{Library, NewBook};
use calibre_formats::{Block, BlockKind, Chapter, Document, write_epub_bytes, write_epub_entry};
use calibre_studio::voice_cloning::encode_wav_pcm16_mono;
use calibre_tauri_lib::desktop::EmbeddedServerHandle;
use reqwest::{Client, Method, Response, StatusCode, header};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::task::JoinSet;

const TAURI_ORIGIN: &str = "http://tauri.localhost";
const CH1_SECRET_SPOILER: &str = "SECRET_DESKTOP_CH1_SPOILER_9981";
const PNG_BYTES: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
];
const CSS_BYTES: &[u8] = b"body { font-family: serif; line-height: 1.5; }\n";

/// Deterministic SplitMix64 PRNG for reproducible chaos workloads.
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

fn synthetic_wav_bytes(duration_s: f32, sample_rate: u32, freq_hz: f32, peak: f32) -> Vec<u8> {
    let count = (duration_s * sample_rate as f32).round() as usize;
    let samples: Vec<f32> = (0..count)
        .map(|i| {
            let t = i as f32 / sample_rate as f32;
            (t * 2.0 * std::f32::consts::PI * freq_hz).sin() * peak
        })
        .collect();
    encode_wav_pcm16_mono(&samples, sample_rate)
}

fn build_rich_desktop_epub(title: &str) -> Vec<u8> {
    let ch0 = Chapter::from_blocks(
        "Down the Rabbit-Hole",
        vec![Block::new(
            "b0",
            BlockKind::Paragraph,
            "ch0#0",
            "Placeholder chapter 0",
        )],
    );
    let ch1 = Chapter::from_blocks(
        "The Pool of Tears",
        vec![Block::new(
            "b1",
            BlockKind::Paragraph,
            "ch1#0",
            format!("Unrevealed plot twist: {CH1_SECRET_SPOILER} the clockmaker was the spy."),
        )],
    );
    let mut doc = Document::new(title, "EPUB", vec![ch0, ch1]);
    doc.authors = vec!["Lewis Carroll".to_string()];

    let raw_epub = write_epub_bytes(&doc).expect("write base epub");

    let ch0_xhtml = r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="en" lang="en">
<head>
  <meta charset="utf-8"/>
  <title>Down the Rabbit-Hole</title>
</head>
<body>
  <h1>Down the Rabbit-Hole</h1>
  <p>Alice took a <em>waistcoat-pocket</em>, a <strong>bold</strong> clue, and a <strong>word</strong>, <em>next</em>.</p>
  <p>Second paragraph: <em>quiet</em>, <strong>loud</strong>. Everything reads cleanly.</p>
</body>
</html>
"#;

    let epub = write_epub_entry(&raw_epub, "OEBPS/chapter-0001.xhtml", ch0_xhtml.as_bytes())
        .expect("replace ch0 xhtml");
    let epub = write_epub_entry(&epub, "OEBPS/images/rabbit.png", PNG_BYTES).expect("embed png");
    write_epub_entry(&epub, "OEBPS/styles/reader.css", CSS_BYTES).expect("embed css")
}

struct DesktopFixture {
    dir: TempDir,
    lib1: Arc<Library>,
    lib2: Arc<Library>,
    handle: EmbeddedServerHandle,
    client: Client,
    book_id: i64,
    book_uuid: String,
    voicebox_dir: std::path::PathBuf,
}

async fn setup_desktop_fixture() -> DesktopFixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let lib1_dir = dir.path().join("lib1");
    let lib2_dir = dir.path().join("lib2");
    let src_dir = dir.path().join("src");
    let state_dir = dir.path().join("state");
    let voicebox_dir = dir.path().join("voicebox");
    fs::create_dir_all(&src_dir).expect("create src dir");
    fs::create_dir_all(&state_dir).expect("create state dir");
    fs::create_dir_all(&voicebox_dir).expect("create voicebox dir");

    let lib1 = Arc::new(Library::create(&lib1_dir).await.expect("create lib1"));
    let epub1_path = src_dir.join("alice_desktop.epub");
    fs::write(&epub1_path, build_rich_desktop_epub("Alice Desktop Fixture"))
        .expect("write epub1");
    let book = lib1
        .add_book(NewBook {
            title: "Alice Desktop Fixture".into(),
            authors: vec!["Lewis Carroll".into()],
            tags: vec!["fantasy".into(), "classic".into()],
            format_files: vec![epub1_path],
            ..Default::default()
        })
        .await
        .expect("add book to lib1");
    let book_uuid = book
        .uuid
        .clone()
        .unwrap_or_else(|| format!("book-{}", book.id));

    let lib2 = Arc::new(Library::create(&lib2_dir).await.expect("create lib2"));
    let epub2_path = src_dir.join("secondary_desktop.epub");
    fs::write(
        &epub2_path,
        build_rich_desktop_epub("Secondary Swapped Library Book"),
    )
    .expect("write epub2");
    lib2.add_book(NewBook {
        title: "Secondary Swapped Library Book".into(),
        authors: vec!["Ada Lovelace".into()],
        tags: vec!["swapped".into()],
        format_files: vec![epub2_path],
        ..Default::default()
    })
    .await
    .expect("add book to lib2");

    let handle = EmbeddedServerHandle::start(lib1.clone(), Some(state_dir))
        .await
        .expect("start embedded desktop loopback server");

    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .expect("build reqwest client");

    DesktopFixture {
        dir,
        lib1,
        lib2,
        handle,
        client,
        book_id: book.id,
        book_uuid,
        voicebox_dir,
    }
}

fn url(base: &str, path: &str) -> String {
    format!("{base}{path}")
}

fn assert_tauri_cors(resp: &Response, context: &str) {
    let allow_origin = resp
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .and_then(|v| v.to_str().ok());
    assert_eq!(
        allow_origin,
        Some(TAURI_ORIGIN),
        "expected desktop CORS Access-Control-Allow-Origin: {TAURI_ORIGIN} for {context}"
    );
}

fn assert_valid_wav_header(bytes: &[u8], context: &str) {
    assert!(
        bytes.len() > 44,
        "{context}: WAV response too short ({} bytes)",
        bytes.len()
    );
    assert_eq!(&bytes[0..4], b"RIFF", "{context}: missing RIFF magic");
    assert_eq!(&bytes[8..12], b"WAVE", "{context}: missing WAVE magic");
}

async fn json_call(
    client: &Client,
    method: Method,
    full_url: &str,
    payload: Option<Value>,
) -> (StatusCode, header::HeaderMap, Value) {
    let mut rb = client.request(method.clone(), full_url).header(header::ORIGIN, TAURI_ORIGIN);
    if let Some(body) = payload {
        rb = rb.json(&body);
    }
    let resp = rb.send().await.unwrap_or_else(|e| panic!("{method} {full_url} failed: {e}"));
    assert_tauri_cors(&resp, full_url);
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.bytes().await.expect("read body bytes");
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, headers, json)
}

#[tokio::test]
async fn desktop_full_end_to_end_workflow() {
    let fx = setup_desktop_fixture().await;
    let base = fx.handle.api_base_url().to_string();

    // ------------------------------------------------------------------
    // 0. Health + CORS preflight checks (allowed Tauri vs evil origin)
    // ------------------------------------------------------------------
    let (st, _, health) = json_call(&fx.client, Method::GET, &url(&base, "/api/health"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(health["status"], "ok");

    let ok_preflight = fx
        .client
        .request(Method::OPTIONS, url(&base, "/api/books"))
        .header(header::ORIGIN, TAURI_ORIGIN)
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "PATCH")
        .send()
        .await
        .expect("allowed preflight");
    assert_eq!(ok_preflight.status(), StatusCode::NO_CONTENT);
    assert_tauri_cors(&ok_preflight, "OPTIONS /api/books");

    let bad_preflight = fx
        .client
        .request(Method::OPTIONS, url(&base, "/api/books"))
        .header(header::ORIGIN, "https://evil.example")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .send()
        .await
        .expect("disallowed preflight");
    assert_eq!(bad_preflight.status(), StatusCode::FORBIDDEN);
    assert!(bad_preflight.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());

    // ------------------------------------------------------------------
    // 1. Library CRUD, Search, Tag Browser, Saved Searches, Catalog, Editor
    // ------------------------------------------------------------------
    let (st, _, created_book) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, "/api/books"),
        Some(json!({
            "title": "Desktop Created Book",
            "authors": ["Grace Hopper"],
            "tags": ["systems", "rust"],
            "format": "txt",
            "content_text": "Compilers turn ideas into silicon."
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create book: {created_book}");
    let created_id = created_book["id"].as_i64().expect("created book id");

    let (st, _, got_book) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, &format!("/api/books/{created_id}")),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got_book["title"], "Desktop Created Book");

    let (st, _, patched_book) = json_call(
        &fx.client,
        Method::PATCH,
        &url(&base, &format!("/api/books/{created_id}")),
        Some(json!({
            "title": "Desktop Patched Book",
            "tags": ["systems", "patched"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "patch book: {patched_book}");
    assert_eq!(patched_book["title"], "Desktop Patched Book");

    let (st, _, put_book) = json_call(
        &fx.client,
        Method::PUT,
        &url(&base, &format!("/api/books/{created_id}")),
        Some(json!({
            "title": "Desktop Put Book",
            "rating": 8
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put book: {put_book}");
    assert_eq!(put_book["title"], "Desktop Put Book");

    let (st, _, search_resp) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, "/api/books?q=Patched"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(search_resp.is_object() || search_resp.is_array());

    let (st, _, list_resp) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, "/api/books"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let books_arr = list_resp["books"]
        .as_array()
        .or_else(|| list_resp.as_array())
        .expect("books array");
    assert!(books_arr.len() >= 2);

    let (st, _, tag_browser) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, "/api/library/tag-browser"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!tag_browser["categories"].as_array().expect("categories").is_empty());

    // Saved Searches CRUD
    let (st, _, _) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, "/api/library/saved-searches"),
        Some(json!({ "name": "desktop_favs", "query": "tag:fantasy" })),
    )
    .await;
    assert!(st.is_success(), "save search status: {st}");

    let (st, _, searches) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, "/api/library/saved-searches"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(searches["searches"]["desktop_favs"], "tag:fantasy");

    let (st, _, _) = json_call(
        &fx.client,
        Method::DELETE,
        &url(&base, "/api/library/saved-searches/desktop_favs"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Catalog JSON & CSV
    let (st, _, cat_json) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, "/api/library/catalog?format=json"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(cat_json.as_array().is_some_and(|a| a.len() >= 2));

    let csv_resp = fx
        .client
        .get(url(&base, "/api/library/catalog?format=csv"))
        .header(header::ORIGIN, TAURI_ORIGIN)
        .send()
        .await
        .expect("catalog csv");
    assert_eq!(csv_resp.status(), StatusCode::OK);
    assert_tauri_cors(&csv_resp, "catalog csv");
    let csv_text = csv_resp.text().await.expect("csv text");
    assert!(csv_text.contains("Alice Desktop Fixture"));

    // EPUB editor read/write/check + traversal rejections
    let (st, _, editor_files) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, &format!("/api/books/{}/editor/files", fx.book_id)),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!editor_files["entries"].as_array().expect("entries").is_empty());

    let (st, _, editor_file) = json_call(
        &fx.client,
        Method::GET,
        &url(
            &base,
            &format!("/api/books/{}/editor/file?path=OEBPS/styles/reader.css", fx.book_id),
        ),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(editor_file["content"].as_str().unwrap_or("").contains("serif"));

    let (st, _, _) = json_call(
        &fx.client,
        Method::PUT,
        &url(&base, &format!("/api/books/{}/editor/file", fx.book_id)),
        Some(json!({
            "path": "OEBPS/styles/reader.css",
            "content": "body { font-family: Georgia, serif; line-height: 1.6; }\n"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, &format!("/api/books/{}/editor/check", fx.book_id)),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    for bad_path in ["../etc/passwd", "OEBPS/./.", "C:/foo"] {
        let encoded = bad_path.replace('/', "%2F");
        let (st_get, _, _) = json_call(
            &fx.client,
            Method::GET,
            &url(
                &base,
                &format!("/api/books/{}/editor/file?path={encoded}", fx.book_id),
            ),
            None,
        )
        .await;
        assert_eq!(st_get, StatusCode::BAD_REQUEST, "GET traversal {bad_path}");

        let (st_put, _, _) = json_call(
            &fx.client,
            Method::PUT,
            &url(&base, &format!("/api/books/{}/editor/file", fx.book_id)),
            Some(json!({ "path": bad_path, "content": "pwn" })),
        )
        .await;
        assert_eq!(st_put, StatusCode::BAD_REQUEST, "PUT traversal {bad_path}");
    }

    // ------------------------------------------------------------------
    // 2. Reader chapters, CSP sandboxed assets, Annotations, Sync, Discuss, Lookup
    // ------------------------------------------------------------------
    let (st, _, chapters) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, &format!("/api/books/{}/chapters", fx.book_id)),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(chapters["chapters"].as_array().expect("chapters").len(), 2);

    let (st, _, ch0) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, &format!("/api/books/{}/chapters/0", fx.book_id)),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let blocks = ch0["blocks"].as_array().expect("coalesced blocks");
    let combined_html: String = blocks
        .iter()
        .filter_map(|b| b["html"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        combined_html.contains("<strong>bold</strong>"),
        "expected distinct <strong> tag in coalesced html: {combined_html}"
    );
    assert!(
        combined_html.contains("<em>waistcoat-pocket</em>"),
        "expected distinct <em> tag in coalesced html: {combined_html}"
    );
    assert!(
        !combined_html.contains(" ,") && !combined_html.contains(" ."),
        "unexpected stray space before punctuation in coalesced html: {combined_html}"
    );

    let asset_resp = fx
        .client
        .get(url(
            &base,
            &format!("/api/books/{}/assets/OEBPS/images/rabbit.png", fx.book_id),
        ))
        .header(header::ORIGIN, TAURI_ORIGIN)
        .send()
        .await
        .expect("asset request");
    assert_eq!(asset_resp.status(), StatusCode::OK);
    assert_tauri_cors(&asset_resp, "asset");
    let csp = asset_resp
        .headers()
        .get(header::CONTENT_SECURITY_POLICY)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        csp.contains("sandbox"),
        "expected Content-Security-Policy sandbox on asset, got '{csp}'"
    );

    // Annotations CRUD + export.md
    let (st, _, created_ann) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, &format!("/api/books/{}/annotations", fx.book_id)),
        Some(json!({
            "chapter_index": 0,
            "start_offset": 12,
            "end_offset": 28,
            "color": "yellow",
            "kind": "highlight",
            "quote": "waistcoat-pocket",
            "note": "Memorable detail"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create annotation: {created_ann}");
    let ann_id = created_ann["annotation"]["id"].as_i64().expect("ann id");

    let (st, _, anns) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, &format!("/api/books/{}/annotations", fx.book_id)),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(anns["annotations"].as_array().expect("anns").len(), 1);

    let md_resp = fx
        .client
        .get(url(
            &base,
            &format!("/api/books/{}/annotations/export.md", fx.book_id),
        ))
        .header(header::ORIGIN, TAURI_ORIGIN)
        .send()
        .await
        .expect("export.md");
    assert_eq!(md_resp.status(), StatusCode::OK);
    assert_tauri_cors(&md_resp, "export.md");
    let md_text = md_resp.text().await.expect("export md text");
    assert!(md_text.starts_with("---\n"));
    assert!(md_text.contains("waistcoat-pocket"));

    let (st, _, _) = json_call(
        &fx.client,
        Method::DELETE,
        &url(
            &base,
            &format!("/api/books/{}/annotations/{ann_id}", fx.book_id),
        ),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Whispersync position PUT/GET
    let (st, _, put_pos) = json_call(
        &fx.client,
        Method::PUT,
        &url(&base, &format!("/api/sync/position/{}", fx.book_uuid)),
        Some(json!({
            "edition": "epub-default",
            "recording_sha256": "deadbeef",
            "source_anchor": "ch0#12",
            "offset_ms": 4200
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put sync pos: {put_pos}");
    assert_eq!(put_pos["applied"], true);

    let (st, _, get_pos) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, &format!("/api/sync/position/{}", fx.book_uuid)),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(get_pos["positions"].as_array().expect("positions").len(), 1);

    // Spoiler-safe discuss
    let (st, _, discuss) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, &format!("/api/books/{}/discuss", fx.book_id)),
        Some(json!({
            "question": "Who is the spy?",
            "chapter_index": 0,
            "spoiler_safe": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "discuss: {discuss}");
    assert_eq!(discuss["spoiler_safe"], true);
    let answer = discuss["answer"].as_str().unwrap_or("");
    assert!(
        !answer.contains(CH1_SECRET_SPOILER),
        "spoiler-safe discuss leaked ch1 secret: {answer}"
    );

    // Lookup
    let (st, _, lookup) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, "/api/lookup?q=waistcoat"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "lookup: {lookup}");

    // ------------------------------------------------------------------
    // 3. Complete Audio & Voice Studio workflow
    // ------------------------------------------------------------------
    let (st, _, mut ai_cfg) =
        json_call(&fx.client, Method::GET, &url(&base, "/api/ai/config"), None).await;
    assert_eq!(st, StatusCode::OK);

    ai_cfg["voicebox_data_dir"] = json!(fx.voicebox_dir.to_string_lossy().into_owned());
    ai_cfg["ollama_url"] = json!("http://127.0.0.1:11434");
    let (st, _, saved_cfg) = json_call(
        &fx.client,
        Method::PUT,
        &url(&base, "/api/ai/config"),
        Some(ai_cfg),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put ai config: {saved_cfg}");

    let (st, _, models) =
        json_call(&fx.client, Method::GET, &url(&base, "/api/ai/models"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(models["models"].as_array().is_some_and(|m| !m.is_empty()));

    let (st, _, personas) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, "/api/studio/voice/personas"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(personas["personas"].as_array().is_some());

    let optimal_wav = synthetic_wav_bytes(5.0, 24_000, 220.0, 0.891);
    let (st, _, validate_resp) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, "/api/studio/voice/validate-clip"),
        Some(json!({
            "label": "desktop_optimal",
            "audio_wav_base64": BASE64_STD.encode(&optimal_wav),
            "composite": {
                "clip_count": 1,
                "gap_ms": 200,
                "fade_in_ms": 15.0,
                "fade_out_ms": 15.0,
                "cosine_fade": true
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "validate-clip: {validate_resp}");
    assert_eq!(validate_resp["overall_valid"], true);

    let (st, _, judge_resp) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, "/api/studio/voice/judge"),
        Some(json!({
            "performance": {
                "sample_id": "desktop_eval_01",
                "persona_id": "aha",
                "engine": "omnivoice",
                "synthesis_model": "k2-fsa/OmniVoice",
                "target_text": "Alice checked her waistcoat pocket.",
                "ref_transcript": "Alice checked her waistcoat pocket.",
                "metrics": {
                    "speaker_cosine_similarity": 0.88,
                    "whisper_wer": 0.03,
                    "integrated_lufs": -18.0,
                    "peak_dbfs": -1.5,
                    "clipped_samples": 0,
                    "duration_s": 5.0
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "voice judge: {judge_resp}");
    assert_eq!(judge_resp["evaluation_mode"], "acoustic_heuristic");

    // Clone voice -> GET voices contains it -> add sample -> preview -> tts speak -> delete
    let clone_sample = synthetic_wav_bytes(1.0, 24_000, 240.0, 0.4);
    let (st, _, cloned) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, "/api/ai/voices/clone"),
        Some(json!({
            "name": "Desktop Cloned Narrator",
            "description": "Created in desktop loopback test",
            "language": "en",
            "engine_target": "both",
            "set_as_default": false,
            "samples": [{
                "label": "Take 1",
                "audio_wav_base64": BASE64_STD.encode(&clone_sample),
                "transcript": "Evening settled over the reading room."
            }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "clone voice: {cloned}");
    let voice_id = cloned["voice"]["id"].as_str().expect("voice id").to_string();

    let (st, _, voices_list) =
        json_call(&fx.client, Method::GET, &url(&base, "/api/ai/voices"), None).await;
    assert_eq!(st, StatusCode::OK);
    let found_cloned = voices_list["voices"]
        .as_array()
        .expect("voices array")
        .iter()
        .any(|v| v["id"].as_str() == Some(&voice_id));
    assert!(
        found_cloned,
        "cloned voice {voice_id} missing from GET /api/ai/voices: {voices_list}"
    );

    let extra_sample = synthetic_wav_bytes(0.8, 24_000, 320.0, 0.4);
    let (st, _, sampled) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, &format!("/api/ai/voices/{voice_id}/samples")),
        Some(json!({
            "label": "Take 2",
            "audio_wav_base64": BASE64_STD.encode(&extra_sample),
            "transcript": "The lantern glowed warmly."
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "add sample: {sampled}");
    assert_eq!(sampled["voice"]["sample_count"], 2);

    let preview_resp = fx
        .client
        .post(url(&base, &format!("/api/ai/voices/{voice_id}/preview")))
        .header(header::ORIGIN, TAURI_ORIGIN)
        .json(&json!({ "text": "Hello from the desktop voice studio." }))
        .send()
        .await
        .expect("voice preview");
    assert_eq!(preview_resp.status(), StatusCode::OK);
    assert_tauri_cors(&preview_resp, "voice preview");
    let preview_bytes = preview_resp.bytes().await.expect("preview bytes");
    assert_valid_wav_header(&preview_bytes, "voice preview");

    let speak_resp = fx
        .client
        .post(url(&base, "/api/tts/speak"))
        .header(header::ORIGIN, TAURI_ORIGIN)
        .json(&json!({ "text": "Reading aloud.", "voice_id": voice_id }))
        .send()
        .await
        .expect("tts speak");
    assert_eq!(speak_resp.status(), StatusCode::OK);
    assert_tauri_cors(&speak_resp, "tts speak");
    let speak_bytes = speak_resp.bytes().await.expect("speak bytes");
    assert_valid_wav_header(&speak_bytes, "tts speak");

    let (st, _, deleted_voice) = json_call(
        &fx.client,
        Method::DELETE,
        &url(&base, &format!("/api/ai/voices/{voice_id}")),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "delete voice: {deleted_voice}");
    assert_eq!(deleted_voice["deleted"], true);

    // Cast & pronunciations PUT/GET
    let (st, _, _) = json_call(
        &fx.client,
        Method::PUT,
        &url(&base, &format!("/api/books/{}/audiobook/cast", fx.book_id)),
        Some(json!({
            "cast": [{ "speaker": "Alice", "voice_id": "design-omnivoice", "style": "curious" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, cast_get) = json_call(
        &fx.client,
        Method::GET,
        &url(&base, &format!("/api/books/{}/audiobook/cast", fx.book_id)),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cast_get["cast"][0]["speaker"], "Alice");

    let (st, _, _) = json_call(
        &fx.client,
        Method::PUT,
        &url(
            &base,
            &format!("/api/books/{}/audiobook/pronunciations", fx.book_id),
        ),
        Some(json!({
            "pronunciations": [{ "term": "waistcoat", "phonetic": "WES-kit" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, pron_get) = json_call(
        &fx.client,
        Method::GET,
        &url(
            &base,
            &format!("/api/books/{}/audiobook/pronunciations", fx.book_id),
        ),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pron_get["pronunciations"][0]["term"], "waistcoat");

    // Audiobook job -> poll chunks -> audio 200 & Range 206 -> revisions -> select-take -> undo/redo
    let jobs_path = format!("/api/books/{}/audiobook/jobs", fx.book_id);
    let (st, _, job_started) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, &jobs_path),
        Some(json!({ "max_chunks": 2, "step_delay_ms": 2 })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "start job: {job_started}");
    let job_id = job_started["job_id"].as_str().expect("job_id").to_string();

    let chunks_path = format!("{jobs_path}/{job_id}/chunks");
    let mut chunks_json = Value::Null;
    for _ in 0..80 {
        let (st, _, body) = json_call(&fx.client, Method::GET, &url(&base, &chunks_path), None).await;
        assert_eq!(st, StatusCode::OK);
        let status = body["status"].as_str().unwrap_or("");
        if status == "completed"
            || body["chunks"]
                .as_array()
                .is_some_and(|c| !c.is_empty() && c[0]["status"] == "ready")
        {
            chunks_json = body;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let first_chunk_id = chunks_json["chunks"][0]["chunk_id"]
        .as_str()
        .expect("first chunk id after polling")
        .to_string();

    let audio_url = url(&base, &format!("{chunks_path}/{first_chunk_id}/audio"));
    let full_audio_resp = fx
        .client
        .get(&audio_url)
        .header(header::ORIGIN, TAURI_ORIGIN)
        .send()
        .await
        .expect("full chunk audio");
    assert_eq!(full_audio_resp.status(), StatusCode::OK);
    assert_tauri_cors(&full_audio_resp, "chunk audio 200");
    let full_wav = full_audio_resp.bytes().await.expect("full wav bytes");
    assert_valid_wav_header(&full_wav, "chunk audio");

    let range_resp = fx
        .client
        .get(&audio_url)
        .header(header::ORIGIN, TAURI_ORIGIN)
        .header(header::RANGE, "bytes=0-43")
        .send()
        .await
        .expect("range chunk audio");
    assert_eq!(range_resp.status(), StatusCode::PARTIAL_CONTENT);
    assert_tauri_cors(&range_resp, "chunk audio 206");
    let content_range = range_resp
        .headers()
        .get(header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_range.starts_with("bytes 0-43/"),
        "unexpected Content-Range: {content_range}"
    );
    let range_bytes = range_resp.bytes().await.expect("range bytes");
    assert_eq!(range_bytes.len(), 44);
    assert_eq!(&range_bytes[..], &full_wav[..44]);

    // Revisions: pause_ms 300 -> 400, pause_ms 250 -> 200
    let rev_url = url(&base, &format!("{jobs_path}/{job_id}/revisions"));
    let (st, _, _) = json_call(
        &fx.client,
        Method::POST,
        &rev_url,
        Some(json!({ "chunk_id": first_chunk_id, "pause_ms": 300 })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "pause_ms=300 must be rejected");

    let (st, _, rev_ok) = json_call(
        &fx.client,
        Method::POST,
        &rev_url,
        Some(json!({ "chunk_id": first_chunk_id, "pause_ms": 250, "reroll": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "pause_ms=250 must succeed: {rev_ok}");

    // Wait briefly until revision take is materialized before selecting take
    for _ in 0..80 {
        let (st, _, body) = json_call(&fx.client, Method::GET, &url(&base, &chunks_path), None).await;
        assert_eq!(st, StatusCode::OK);
        let takes_len = body["chunks"][0]["takes"]
            .as_array()
            .map_or(0, Vec::len);
        if takes_len >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let (st, _, sel_resp) = json_call(
        &fx.client,
        Method::POST,
        &url(
            &base,
            &format!("{chunks_path}/{first_chunk_id}/select-take"),
        ),
        Some(json!({ "take_index": 0 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "select-take: {sel_resp}");

    let (st, _, undo_resp) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, &format!("{jobs_path}/{job_id}/undo")),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "undo: {undo_resp}");

    let (st, _, redo_resp) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, &format!("{jobs_path}/{job_id}/redo")),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "redo: {redo_resp}");

    // ------------------------------------------------------------------
    // 4. Preferences, Media Servers CRUD (SSRF blocked), Backup create/inspect/verify
    // ------------------------------------------------------------------
    let (st, _, prefs) =
        json_call(&fx.client, Method::GET, &url(&base, "/api/preferences"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(prefs.is_object());

    let (st, _, updated_prefs) = json_call(
        &fx.client,
        Method::PUT,
        &url(&base, "/api/preferences"),
        Some(json!({ "look_and_feel": { "show_cover": true } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put preferences: {updated_prefs}");

    let (st, _, _) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, "/api/preferences/reset"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Media servers SSRF check
    let (st, _, ssrf_resp) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, "/api/media-servers"),
        Some(json!({
            "name": "Metadata Probe",
            "kind": "jellyfin",
            "base_url": "http://169.254.169.254/latest/meta-data",
            "api_token": "tok-secret-123456"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "SSRF must be rejected: {ssrf_resp}");

    let (st, _, ms_created) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, "/api/media-servers"),
        Some(json!({
            "name": "Local Jellyfin",
            "kind": "jellyfin",
            "base_url": "http://127.0.0.1:8096",
            "api_token": "super-secret-token-9876"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create media server: {ms_created}");
    let ms_id = ms_created["server"]["id"].as_str().expect("ms id").to_string();
    assert_eq!(ms_created["server"]["has_token"], true);

    let (st, _, ms_list) =
        json_call(&fx.client, Method::GET, &url(&base, "/api/media-servers"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ms_list["servers"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|s| s["id"] == ms_id)));

    let (st, _, _) = json_call(
        &fx.client,
        Method::DELETE,
        &url(&base, &format!("/api/media-servers/{ms_id}")),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Backup create / inspect / verify
    let backup_path = fx.dir.path().join("desktop-test.calibre-backup.db");
    let (st, _, backup_created) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, "/api/library/backup/create"),
        Some(json!({
            "out_path": backup_path,
            "include_state": true,
            "include_voices": true,
            "notes": "desktop loopback e2e"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "backup create: {backup_created}");
    assert!(backup_path.is_file());

    let (st, _, inspected) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, "/api/library/backup/inspect"),
        Some(json!({ "backup_path": backup_path })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "backup inspect: {inspected}");
    assert!(inspected["book_count"].as_u64().unwrap_or(0) >= 2);

    let (st, _, verified) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, "/api/library/backup/verify"),
        Some(json!({ "backup_path": backup_path })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "backup verify: {verified}");
    assert_eq!(verified["ok"], true);
    assert_eq!(verified["integrity_ok"], true);
    assert_eq!(verified["manifest_ok"], true);

    fx.handle.shutdown().await;
}

#[tokio::test]
async fn desktop_chaos_monkey_concurrent_stress() {
    let fx = setup_desktop_fixture().await;
    let base = fx.handle.api_base_url().to_string();
    let book_id = fx.book_id;
    let lib1 = fx.lib1.clone();
    let lib2 = fx.lib2.clone();

    // Seed one studio job so concurrent chaos tasks can hammer revisions/undo/redo/audio ranges.
    let jobs_path = format!("/api/books/{book_id}/audiobook/jobs");
    let (st, _, start_body) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, &jobs_path),
        Some(json!({ "job_id": "chaos-desktop-job", "max_chunks": 2, "step_delay_ms": 1 })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "seed studio job: {start_body}");
    let job_id = "chaos-desktop-job".to_string();

    let mut chunk_id = "c0".to_string();
    let chunks_path = format!("{jobs_path}/{job_id}/chunks");
    for _ in 0..80 {
        let (st, _, body) = json_call(&fx.client, Method::GET, &url(&base, &chunks_path), None).await;
        if st == StatusCode::OK
            && let Some(cid) = body["chunks"][0]["chunk_id"].as_str()
        {
            chunk_id = cid.to_string();
            if body["chunks"][0]["status"] == "ready" {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let handle = Arc::new(fx.handle);
    let mut join_set = JoinSet::new();
    let task_count = 14usize;

    let run = async {
        // Task 0: continuously hot-swap active library between lib1 and lib2.
        {
            let h = Arc::clone(&handle);
            let l1 = lib1.clone();
            let l2 = lib2.clone();
            join_set.spawn(async move {
                for i in 0..24 {
                    if i % 2 == 0 {
                        h.swap_library(l2.clone()).await;
                    } else {
                        h.swap_library(l1.clone()).await;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            });
        }

        // Tasks 1..14: concurrent HTTP chaos workers.
        for tid in 1..task_count {
            let client = fx.client.clone();
            let base = base.clone();
            let jobs_path = jobs_path.clone();
            let job_id = job_id.clone();
            let chunks_path = chunks_path.clone();
            let chunk_id = chunk_id.clone();
            join_set.spawn(async move {
                let mut rng = SplitMix64(0xDEAD_BEEF_CAFE_0000 ^ (tid as u64).wrapping_mul(1337));
                let bad_ranges = [
                    "bytes=0-43",
                    "bytes=abc-def",
                    "bytes=999999999-1000000000",
                    "bytes=50-10",
                    "items=0-5",
                ];
                let traversals = ["../etc/passwd", "OEBPS/./.", "C:/foo", "../../../../tmp/pwn"];
                let malformed_bodies = ["{not valid json", "[]", "", "{\"pause_ms\":\"nope\"}"];

                for step in 0..22 {
                    let choice = rng.next_usize(10);
                    let resp = match choice {
                        0 => {
                            // Studio revisions (valid & invalid pause_ms)
                            let pause_ms = if step % 2 == 0 { 250 } else { 300 };
                            client
                                .post(url(&base, &format!("{jobs_path}/{job_id}/revisions")))
                                .header(header::ORIGIN, TAURI_ORIGIN)
                                .json(&json!({ "chunk_id": chunk_id, "pause_ms": pause_ms }))
                                .send()
                                .await
                        }
                        1 => {
                            // Undo / Redo storm
                            let op = if step % 2 == 0 { "undo" } else { "redo" };
                            client
                                .post(url(&base, &format!("{jobs_path}/{job_id}/{op}")))
                                .header(header::ORIGIN, TAURI_ORIGIN)
                                .send()
                                .await
                        }
                        2 => {
                            // Chunk audio Range chaos
                            let range_hdr = bad_ranges[rng.next_usize(bad_ranges.len())];
                            client
                                .get(url(&base, &format!("{chunks_path}/{chunk_id}/audio")))
                                .header(header::ORIGIN, TAURI_ORIGIN)
                                .header(header::RANGE, range_hdr)
                                .send()
                                .await
                        }
                        3 => {
                            // Clone + immediate delete voice
                            let wav = synthetic_wav_bytes(0.4, 24_000, 300.0, 0.3);
                            let res = client
                                .post(url(&base, "/api/ai/voices/clone"))
                                .header(header::ORIGIN, TAURI_ORIGIN)
                                .json(&json!({
                                    "name": format!("chaos-{tid}-{step}"),
                                    "samples": [{
                                        "label": "s1",
                                        "audio_wav_base64": BASE64_STD.encode(&wav)
                                    }]
                                }))
                                .send()
                                .await;
                            if let Ok(r) = res {
                                let status = r.status();
                                if status.is_server_error() {
                                    let body = r.text().await.unwrap_or_default();
                                    panic!("desktop chaos voice clone returned {status}: {body}");
                                }
                                if let Ok(v) = r.json::<Value>().await
                                    && let Some(vid) = v["voice"]["id"].as_str()
                                {
                                    let del = client
                                        .delete(url(&base, &format!("/api/ai/voices/{vid}")))
                                        .header(header::ORIGIN, TAURI_ORIGIN)
                                        .send()
                                        .await
                                        .expect("chaos delete voice");
                                    assert!(
                                        !del.status().is_server_error(),
                                        "desktop chaos voice delete returned {}",
                                        del.status()
                                    );
                                }
                                continue;
                            }
                            res
                        }
                        4 => {
                            // Malformed WAV base64 clone probe
                            client
                                .post(url(&base, "/api/ai/voices/clone"))
                                .header(header::ORIGIN, TAURI_ORIGIN)
                                .json(&json!({
                                    "name": "bad-wav",
                                    "samples": [{ "label": "bad", "audio_wav_base64": "!!!not-base64!!!" }]
                                }))
                                .send()
                                .await
                        }
                        5 => {
                            // Annotations create / list / export
                            client
                                .post(url(&base, &format!("/api/books/{book_id}/annotations")))
                                .header(header::ORIGIN, TAURI_ORIGIN)
                                .json(&json!({
                                    "chapter_index": 0,
                                    "start_offset": step,
                                    "end_offset": step + 5,
                                    "quote": format!("chaos quote {tid}-{step}"),
                                    "note": "chaos"
                                }))
                                .send()
                                .await
                        }
                        6 => {
                            // Malformed JSON bodies
                            let raw = malformed_bodies[rng.next_usize(malformed_bodies.len())];
                            client
                                .patch(url(&base, &format!("/api/books/{book_id}")))
                                .header(header::ORIGIN, TAURI_ORIGIN)
                                .header(header::CONTENT_TYPE, "application/json")
                                .body(raw)
                                .send()
                                .await
                        }
                        7 => {
                            // Traversal probes across editor & job_id
                            let bad = traversals[rng.next_usize(traversals.len())];
                            if step % 2 == 0 {
                                client
                                    .put(url(&base, &format!("/api/books/{book_id}/editor/file")))
                                    .header(header::ORIGIN, TAURI_ORIGIN)
                                    .json(&json!({ "path": bad, "content": "nope" }))
                                    .send()
                                    .await
                            } else {
                                client
                                    .post(url(&base, &jobs_path))
                                    .header(header::ORIGIN, TAURI_ORIGIN)
                                    .json(&json!({ "job_id": bad }))
                                    .send()
                                    .await
                            }
                        }
                        8 => {
                            // Health & books reads across swaps
                            let path = if step % 2 == 0 { "/api/health" } else { "/api/books" };
                            client
                                .get(url(&base, path))
                                .header(header::ORIGIN, TAURI_ORIGIN)
                                .send()
                                .await
                        }
                        _ => {
                            // Export annotations markdown & voices listing
                            let path = if step % 2 == 0 {
                                format!("/api/books/{book_id}/annotations/export.md")
                            } else {
                                "/api/ai/voices".to_string()
                            };
                            client
                                .get(url(&base, &path))
                                .header(header::ORIGIN, TAURI_ORIGIN)
                                .send()
                                .await
                        }
                    };

                    let resp = resp.unwrap_or_else(|e| {
                        panic!("desktop chaos task {tid} step {step} transport error: {e}")
                    });
                    let status = resp.status();
                    assert!(
                        !status.is_server_error(),
                        "desktop chaos task {tid} step {step} (choice={choice}) returned HTTP {status}"
                    );
                }
            });
        }

        while let Some(res) = join_set.join_next().await {
            res.expect("desktop chaos task panicked");
        }
    };

    tokio::time::timeout(Duration::from_secs(60), run)
        .await
        .expect("desktop chaos suite deadlocked / timed out");

    // Restore lib1 and verify server health + library integrity.
    handle.swap_library(lib1).await;

    let (st, _, health) =
        json_call(&fx.client, Method::GET, &url(&base, "/api/health"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(health["status"], "ok");

    let (st, _, check) = json_call(
        &fx.client,
        Method::POST,
        &url(&base, "/api/library/check"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "post-chaos library check failed: {check}");

    let owned_handle = Arc::try_unwrap(handle)
        .ok()
        .expect("all chaos tasks finished and dropped handle clones");
    owned_handle.shutdown().await;
}
