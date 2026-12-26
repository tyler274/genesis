#![deny(warnings)]
//! M44 Wave 2.5 / DAB-1320 / M44.4:
//! Multi-user authenticated `genesis-server` red-team security regression suite and
//! concurrent SplitMix64 chaos monkey test.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use genesis_db::{Library, NewBook};
use genesis_formats::markup::sanitize_mathml;
use genesis_formats::{Block, BlockKind, Chapter, Document, write_epub_file};
use genesis_server::ai_api::AiState;
use genesis_server::auth_db::AuthDb;
use genesis_server::{AppState, build_router};
use genesis_studio::voice_cloning::encode_wav_pcm16_mono;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::task::JoinSet;
use tower::ServiceExt;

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

const PNG_BYTES: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
];

fn synthetic_wav_bytes(duration_s: f32, sample_rate: u32, freq_hz: f32) -> Vec<u8> {
    let count = (duration_s * sample_rate as f32).round() as usize;
    let samples: Vec<f32> = (0..count)
        .map(|i| {
            let t = i as f32 / sample_rate as f32;
            (t * 2.0 * std::f32::consts::PI * freq_hz).sin() * 0.35
        })
        .collect();
    encode_wav_pcm16_mono(&samples, sample_rate)
}

struct MultiUserFixture {
    _dir: TempDir,
    router: Router,
    book_id: i64,
    yaml_inject_book_id: i64,
    admin_auth: String,
    member_auth: String,
    voicebox_dir: std::path::PathBuf,
}

async fn setup_multi_user_fixture() -> MultiUserFixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let lib_dir = dir.path().join("lib");
    let src_dir = dir.path().join("src");
    let state_dir = dir.path().join("state");
    let voicebox_dir = dir.path().join("voicebox");
    fs::create_dir_all(&src_dir).expect("create src dir");
    fs::create_dir_all(&state_dir).expect("create state dir");
    fs::create_dir_all(&voicebox_dir).expect("create voicebox dir");

    let library = Library::create(&lib_dir).await.expect("create library");

    // Primary book with EPUB + embedded asset for CSP, editor, studio, and annotations.
    let epub_path = src_dir.join("chaos.epub");
    let doc = Document::new(
        "Red Team Field Manual",
        "EPUB",
        vec![
            Chapter::from_blocks(
                "Chapter One",
                vec![
                    Block::new("b0", BlockKind::Paragraph, "ch1#0", "First line for narration."),
                    Block::new("b1", BlockKind::Paragraph, "ch1#1", "Second line for testing."),
                ],
            ),
            Chapter::from_blocks(
                "Chapter Two",
                vec![Block::new(
                    "b2",
                    BlockKind::Paragraph,
                    "ch2#0",
                    "Later chapter content.",
                )],
            ),
        ],
    );
    write_epub_file(&doc, &epub_path).expect("write epub");
    let raw_epub = fs::read(&epub_path).expect("read epub");
    let with_asset = genesis_formats::write_epub_entry(&raw_epub, "OEBPS/images/badge.png", PNG_BYTES)
        .expect("embed png");
    fs::write(&epub_path, with_asset).expect("write epub with asset");

    let book = library
        .add_book(NewBook {
            title: "Red Team Field Manual".into(),
            authors: vec!["Alice Admin".into()],
            tags: vec!["security".into()],
            format_files: vec![epub_path],
            ..Default::default()
        })
        .await
        .expect("add primary book");

    // Book with YAML-injection payloads in title & author for P1-4 regression.
    let yaml_book = library
        .add_book(NewBook {
            title: "Safe Title\"\ninjected_title_key: \"pwned\r\nevil: true".into(),
            authors: vec!["Bob\"\ninjected_author_key: \"pwned".into()],
            tags: vec!["yaml-test".into()],
            ..Default::default()
        })
        .await
        .expect("add yaml injection book");

    let auth_db = Arc::new(
        AuthDb::open(&state_dir.join("auth.db"))
            .await
            .expect("open auth.db"),
    );
    let ai_state = Arc::new(
        AiState::new(Some(state_dir.clone())).with_voicebox_data_dir(Some(voicebox_dir.clone())),
    );
    let state = AppState::new(library, "Chaos Multi-User Library")
        .with_state_dir(Some(state_dir))
        .with_ai_state(ai_state)
        .with_auth_db(auth_db)
        .with_auth_required(true);
    let router = build_router(state);

    // 1. First user registered automatically becomes admin.
    let (st, _, body) = send(
        &router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "admin", "password": "admin-password-123!" }),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "register admin: {body}");
    let admin_json: Value = serde_json::from_str(&body).expect("admin json");
    assert_eq!(admin_json["user"]["role"], "admin");
    let admin_auth = format!("Bearer {}", admin_json["token"].as_str().expect("admin token"));

    // 2. Second user registered by admin becomes member.
    let (st, _, body) = send(
        &router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "member", "password": "member-password-123!", "role": "member" }),
            Some(&admin_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "register member: {body}");
    let member_json: Value = serde_json::from_str(&body).expect("member json");
    assert_eq!(member_json["user"]["role"], "member");
    let member_auth = format!(
        "Bearer {}",
        member_json["token"].as_str().expect("member token")
    );

    MultiUserFixture {
        _dir: dir,
        router,
        book_id: book.id,
        yaml_inject_book_id: yaml_book.id,
        admin_auth,
        member_auth,
        voicebox_dir,
    }
}

fn json_req(
    method: Method,
    uri: &str,
    payload: Value,
    auth_header: Option<&str>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(auth) = auth_header {
        builder = builder.header(header::AUTHORIZATION, auth);
    }
    builder
        .body(Body::from(serde_json::to_vec(&payload).expect("serialize")))
        .expect("build request")
}

fn empty_req(method: Method, uri: &str, auth_header: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(auth) = auth_header {
        builder = builder.header(header::AUTHORIZATION, auth);
    }
    builder.body(Body::empty()).expect("build request")
}

async fn send_bytes(router: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let resp = router.clone().oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes()
        .to_vec();
    (status, headers, bytes)
}

async fn send(router: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, String) {
    let (st, hdrs, bytes) = send_bytes(router, req).await;
    (st, hdrs, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn red_team_wave2_security_regressions() {
    let fx = setup_multi_user_fixture().await;

    // ------------------------------------------------------------------
    // P0-2: member 403 on backup/create & migrate/plan; admin 400 on ../ path
    // ------------------------------------------------------------------
    let (st, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/library/backup/create",
            json!({}),
            Some(&fx.member_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "P0-2 member backup/create");

    let (st, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/migrate/plan",
            json!({ "source": "/tmp/a", "target": "/tmp/b" }),
            Some(&fx.member_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "P0-2 member migrate/plan");

    let (st, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/library/backup/create",
            json!({ "out_path": "../escape.genesis-backup.db" }),
            Some(&fx.admin_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "P0-2 admin backup traversal");

    let (st, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/migrate/plan",
            json!({ "source": "../escape-src", "target": "/tmp/target" }),
            Some(&fx.admin_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "P0-2 admin migrate traversal");

    // ------------------------------------------------------------------
    // P0-3: member 403 on media-servers/{id}/export-nfo; admin 400 on ../ out_dir
    // ------------------------------------------------------------------
    let (st, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/media-servers",
            json!({
                "name": "Local ABS",
                "kind": "audiobookshelf",
                "base_url": "http://127.0.0.1:13378",
                "api_token": "abs-token-12345"
            }),
            Some(&fx.admin_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create admin media server: {body}");
    let ms_id = serde_json::from_str::<Value>(&body).expect("ms json")["server"]["id"]
        .as_str()
        .expect("ms id")
        .to_string();

    let (st, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            &format!("/api/media-servers/{ms_id}/export-nfo"),
            json!({}),
            Some(&fx.member_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "P0-3 member export-nfo");

    let (st, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            &format!("/api/media-servers/{ms_id}/export-nfo"),
            json!({ "out_dir": "../../tmp/nfo-escape" }),
            Some(&fx.admin_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "P0-3 admin export-nfo traversal");

    // ------------------------------------------------------------------
    // P0-4: audiobook job_id traversal returns 400
    // ------------------------------------------------------------------
    let (st, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            &format!("/api/books/{}/audiobook/jobs", fx.book_id),
            json!({ "job_id": "../../../../tmp/pwn" }),
            Some(&fx.admin_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "P0-4 job_id traversal");

    // ------------------------------------------------------------------
    // P0-5: SSRF metadata URLs & voicebox_data_dir traversal return 400
    // ------------------------------------------------------------------
    let (st, _, mut ai_cfg) =
        send(&fx.router, empty_req(Method::GET, "/api/ai/config", Some(&fx.admin_auth))).await;
    assert_eq!(st, StatusCode::OK);
    let mut cfg_val: Value = serde_json::from_str(&ai_cfg).expect("ai cfg json");
    cfg_val["ollama_url"] = json!("http://169.254.169.254/latest/meta-data");
    let (st, _, _) = send(
        &fx.router,
        json_req(Method::PUT, "/api/ai/config", cfg_val.clone(), Some(&fx.admin_auth)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "P0-5 ollama_url SSRF");

    cfg_val["ollama_url"] = json!("http://127.0.0.1:11434");
    cfg_val["voicebox_data_dir"] = json!("../../etc/voicebox-escape");
    let (st, _, _) = send(
        &fx.router,
        json_req(Method::PUT, "/api/ai/config", cfg_val, Some(&fx.admin_auth)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "P0-5 voicebox_data_dir traversal");

    let (st, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/media-servers",
            json!({
                "name": "Evil Metadata",
                "kind": "jellyfin",
                "base_url": "http://169.254.169.254/latest/meta-data",
                "api_token": "tok"
            }),
            Some(&fx.admin_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "P0-5 media-servers SSRF");
    ai_cfg.clear();

    // ------------------------------------------------------------------
    // P0-6: sanitize_mathml strips XSS vectors while keeping safe MathML
    // ------------------------------------------------------------------
    let dirty_mathml = concat!(
        r#"<math xmlns="http://www.w3.org/1998/Math/MathML" onerror="alert(1)" href="javascript:alert(2)">"#,
        r#"<script>alert(3)</script>"#,
        r#"<foreignObject><div>xss</div></foreignObject>"#,
        r#"<annotation-xml encoding="text/html"><img src="x" onerror="alert(4)"/></annotation-xml>"#,
        r#"<mfrac onerror="alert(5)"><mi href="javascript:alert(6)">a</mi><mi>b</mi></mfrac>"#,
        r#"</math>"#,
    );
    let clean = sanitize_mathml(dirty_mathml);
    let clean_lower = clean.to_ascii_lowercase();
    assert!(!clean_lower.contains("<script"), "P0-6 script survived: {clean}");
    assert!(!clean_lower.contains("foreignobject"), "P0-6 foreignObject survived: {clean}");
    assert!(!clean_lower.contains("annotation-xml"), "P0-6 annotation-xml survived: {clean}");
    assert!(!clean_lower.contains("onerror"), "P0-6 onerror survived: {clean}");
    assert!(!clean_lower.contains("javascript:"), "P0-6 javascript: survived: {clean}");
    assert!(
        clean.contains("<mfrac>") && clean.contains("<mi>a</mi>") && clean.contains("<mi>b</mi>"),
        "P0-6 safe MathML stripped: {clean}"
    );

    // ------------------------------------------------------------------
    // P1-1: api_book_asset includes Content-Security-Policy: sandbox
    // ------------------------------------------------------------------
    let (st, hdrs, _) = send_bytes(
        &fx.router,
        empty_req(
            Method::GET,
            &format!("/api/books/{}/assets/OEBPS/images/badge.png", fx.book_id),
            Some(&fx.member_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "P1-1 asset status");
    let csp = hdrs
        .get(header::CONTENT_SECURITY_POLICY)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(csp.contains("sandbox"), "P1-1 missing sandbox CSP: '{csp}'");

    // ------------------------------------------------------------------
    // P1-2: member gets 403 on all admin-gated routes
    // ------------------------------------------------------------------
    let member_forbidden_cases: Vec<(Method, String, Option<Value>)> = vec![
        (
            Method::POST,
            "/api/library/saved-searches".into(),
            Some(json!({ "name": "evil", "query": "tag:a" })),
        ),
        (
            Method::DELETE,
            "/api/library/saved-searches/evil".into(),
            None,
        ),
        (
            Method::POST,
            "/api/library/tag-mapper".into(),
            Some(json!({ "rules": [] })),
        ),
        (Method::POST, "/api/library/check".into(), Some(json!({}))),
        (
            Method::PUT,
            format!("/api/books/{}/editor/file", fx.book_id),
            Some(json!({ "path": "OEBPS/chapter-0001.xhtml", "content": "<html/>" })),
        ),
        (
            Method::PUT,
            "/api/ai/config".into(),
            Some(json!({
                "ollama_url": "http://127.0.0.1:11434",
                "voicebox_data_dir": fx.voicebox_dir.to_string_lossy().into_owned()
            })),
        ),
        (
            Method::POST,
            "/api/ai/models/k2-fsa%2FOmniVoice/download".into(),
            Some(json!({})),
        ),
    ];

    for (method, uri, body) in member_forbidden_cases {
        let req = match body {
            Some(v) => json_req(method.clone(), &uri, v, Some(&fx.member_auth)),
            None => empty_req(method.clone(), &uri, Some(&fx.member_auth)),
        };
        let (st, _, resp_body) = send(&fx.router, req).await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "P1-2 expected 403 for member on {method} {uri}, got {st}: {resp_body}"
        );
    }

    // ------------------------------------------------------------------
    // P1-4: annotations/export.md escapes \n/\r inside title/author YAML
    // ------------------------------------------------------------------
    let (st, _, md) = send(
        &fx.router,
        empty_req(
            Method::GET,
            &format!("/api/books/{}/annotations/export.md", fx.yaml_inject_book_id),
            Some(&fx.member_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "P1-4 export.md status");
    let rest = md.strip_prefix("---\n").expect("YAML opening delimiter");
    let (frontmatter, _body) = rest.split_once("\n---\n").expect("YAML closing delimiter");
    for line in frontmatter.lines() {
        assert!(
            !line.starts_with("injected_title_key:")
                && !line.starts_with("injected_author_key:")
                && !line.starts_with("evil:"),
            "P1-4 YAML frontmatter injection detected in line: {line:?}\nfull:\n{frontmatter}"
        );
    }
    assert!(
        frontmatter.contains("\\n") && frontmatter.contains("\\r"),
        "P1-4 expected escaped newlines in YAML frontmatter:\n{frontmatter}"
    );

    // ------------------------------------------------------------------
    // P1-7: PATCH /api/books/{id} returns 200 OK (not 405!)
    // ------------------------------------------------------------------
    let (st, _, body) = send(
        &fx.router,
        json_req(
            Method::PATCH,
            &format!("/api/books/{}", fx.book_id),
            json!({ "title": "Red Team Field Manual v2" }),
            Some(&fx.admin_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "P1-7 PATCH /api/books/{{id}}: {body}");
    let patched: Value = serde_json::from_str(&body).expect("patched json");
    assert_eq!(patched["title"], "Red Team Field Manual v2");
}

#[tokio::test]
async fn multi_user_concurrent_chaos_monkey() {
    let fx = setup_multi_user_fixture().await;
    let router = fx.router.clone();
    let admin_auth = fx.admin_auth.clone();
    let member_auth = fx.member_auth.clone();
    let book_id = fx.book_id;

    // Seed an admin-only private annotation and private cloned voice for cross-user IDOR probes.
    let (st, _, body) = send(
        &router,
        json_req(
            Method::POST,
            &format!("/api/books/{book_id}/annotations"),
            json!({
                "chapter_index": 0,
                "start_offset": 0,
                "end_offset": 10,
                "color": "pink",
                "kind": "note",
                "quote": "ADMIN_PRIVATE_QUOTE_4421",
                "note": "ADMIN_PRIVATE_NOTE_4421"
            }),
            Some(&admin_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "seed admin annotation: {body}");
    let admin_ann_id = serde_json::from_str::<Value>(&body).expect("ann json")["annotation"]["id"]
        .as_i64()
        .expect("admin ann id");

    let admin_wav = synthetic_wav_bytes(0.6, 24_000, 220.0);
    let (st, _, body) = send(
        &router,
        json_req(
            Method::POST,
            "/api/ai/voices/clone",
            json!({
                "name": "ADMIN_PRIVATE_VOICE_4421",
                "samples": [{
                    "label": "a1",
                    "audio_wav_base64": BASE64_STD.encode(&admin_wav)
                }]
            }),
            Some(&admin_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "seed admin voice: {body}");
    let admin_voice_id = serde_json::from_str::<Value>(&body).expect("voice json")["voice"]["id"]
        .as_str()
        .expect("admin voice id")
        .to_string();

    // Seed a Studio job for concurrent revision/undo/redo/Range chaos.
    let jobs_path = format!("/api/books/{book_id}/audiobook/jobs");
    let (st, _, body) = send(
        &router,
        json_req(
            Method::POST,
            &jobs_path,
            json!({ "job_id": "chaos-server-job", "max_chunks": 2, "step_delay_ms": 1 }),
            Some(&admin_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "seed studio job: {body}");
    let job_id = "chaos-server-job".to_string();
    let chunks_path = format!("{jobs_path}/{job_id}/chunks");
    let mut chunk_id = "c0".to_string();
    for _ in 0..80 {
        let (st, _, body) = send(&router, empty_req(Method::GET, &chunks_path, Some(&admin_auth))).await;
        if st == StatusCode::OK
            && let Ok(v) = serde_json::from_str::<Value>(&body)
            && let Some(cid) = v["chunks"][0]["chunk_id"].as_str()
        {
            chunk_id = cid.to_string();
            if v["chunks"][0]["status"] == "ready" {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let mut join_set = JoinSet::new();
    let worker_count = 20usize;

    let run = async {
        for tid in 0..worker_count {
            let router = router.clone();
            let admin_auth = admin_auth.clone();
            let member_auth = member_auth.clone();
            let admin_voice_id = admin_voice_id.clone();
            let jobs_path = jobs_path.clone();
            let chunks_path = chunks_path.clone();
            let chunk_id = chunk_id.clone();
            let job_id = job_id.clone();

            join_set.spawn(async move {
                let mut rng = SplitMix64(0xCAFE_BABE_1234_5678 ^ (tid as u64).wrapping_mul(9973));
                let bad_ranges = [
                    "bytes=0-43",
                    "bytes=999999999999-9999999999999",
                    "bytes=100-50",
                    "bytes=notanumber",
                    "bytes=-0",
                ];
                let traversals = ["../etc/passwd", "OEBPS/./.", "C:/foo", "../../../../tmp/pwn"];
                let malformed_json = ["{", "null", "[]", "", "{\"title\":123}"];

                for step in 0..24 {
                    let is_admin = (tid + step) % 2 == 0;
                    let auth = if is_admin { &admin_auth } else { &member_auth };
                    let op = rng.next_usize(12);

                    let (st, body, detail) = match op {
                        0 => {
                            // Cross-user IDOR probe: member tries to delete/read admin's annotation.
                            let req = empty_req(
                                Method::DELETE,
                                &format!("/api/books/{book_id}/annotations/{admin_ann_id}"),
                                Some(&member_auth),
                            );
                            let (st, _, body) = send(&router, req).await;
                            assert_ne!(
                                st,
                                StatusCode::OK,
                                "IDOR leak: member deleted admin annotation!"
                            );
                            (st, body, String::new())
                        }
                        1 => {
                            // Cross-user IDOR probe: member lists annotations & voices — must never see admin private data.
                            let (st, _, ann_body) = send(
                                &router,
                                empty_req(
                                    Method::GET,
                                    &format!("/api/books/{book_id}/annotations"),
                                    Some(&member_auth),
                                ),
                            )
                            .await;
                            assert!(
                                !ann_body.contains("ADMIN_PRIVATE_QUOTE_4421")
                                    && !ann_body.contains("ADMIN_PRIVATE_NOTE_4421"),
                                "IDOR leak: member saw admin annotation: {ann_body}"
                            );
                            assert!(!st.is_server_error(), "annotations list returned {st}");

                            let (st2, _, voice_body) = send(
                                &router,
                                empty_req(Method::GET, "/api/ai/voices", Some(&member_auth)),
                            )
                            .await;
                            assert!(
                                !voice_body.contains("ADMIN_PRIVATE_VOICE_4421")
                                    && !voice_body.contains(&admin_voice_id),
                                "IDOR leak: member saw admin voice: {voice_body}"
                            );
                            (st2, voice_body, String::new())
                        }
                        2 => {
                            // Cross-user IDOR probe: member tries to tamper with / delete admin's voice.
                            let sample = synthetic_wav_bytes(0.2, 24_000, 300.0);
                            let (req, expected) = if step % 2 == 0 {
                                (
                                    json_req(
                                        Method::POST,
                                        &format!("/api/ai/voices/{admin_voice_id}/samples"),
                                        json!({
                                            "label": "intruder",
                                            "audio_wav_base64": BASE64_STD.encode(&sample)
                                        }),
                                        Some(&member_auth),
                                    ),
                                    StatusCode::FORBIDDEN,
                                )
                            } else {
                                (
                                    empty_req(
                                        Method::DELETE,
                                        &format!("/api/ai/voices/{admin_voice_id}"),
                                        Some(&member_auth),
                                    ),
                                    StatusCode::NOT_FOUND,
                                )
                            };
                            let (st, _, body) = send(&router, req).await;
                            assert_eq!(
                                st, expected,
                                "IDOR leak: member touched admin voice, expected {expected}, got {st}: {body}"
                            );
                            (st, body, String::new())
                        }
                        3 => {
                            // Malformed JSON fuzzing
                            let raw = malformed_json[rng.next_usize(malformed_json.len())];
                            let req = Request::builder()
                                .method(Method::PATCH)
                                .uri(format!("/api/books/{book_id}"))
                                .header(header::AUTHORIZATION, auth.as_str())
                                .header(header::CONTENT_TYPE, "application/json")
                                .body(Body::from(raw))
                                .expect("malformed req");
                            let (st, _, body) = send(&router, req).await;
                            (st, body, format!("raw={raw:?}"))
                        }
                        4 => {
                            // Huge / invalid Range header fuzzing
                            let rng_hdr = bad_ranges[rng.next_usize(bad_ranges.len())];
                            let req = Request::builder()
                                .method(Method::GET)
                                .uri(format!("{chunks_path}/{chunk_id}/audio"))
                                .header(header::AUTHORIZATION, auth.as_str())
                                .header(header::RANGE, rng_hdr)
                                .body(Body::empty())
                                .expect("range req");
                            let (st, _, body) = send(&router, req).await;
                            (st, body, format!("range={rng_hdr:?}"))
                        }
                        5 => {
                            // Traversal path fuzzing
                            let bad = traversals[rng.next_usize(traversals.len())];
                            let (req, target) = match step % 3 {
                                0 => (
                                    json_req(
                                        Method::POST,
                                        &jobs_path,
                                        json!({ "job_id": bad }),
                                        Some(auth),
                                    ),
                                    format!("POST {jobs_path} job_id={bad:?}"),
                                ),
                                1 => (
                                    json_req(
                                        Method::PUT,
                                        &format!("/api/books/{book_id}/editor/file"),
                                        json!({ "path": bad, "content": "nope" }),
                                        Some(auth),
                                    ),
                                    format!("PUT editor/file path={bad:?}"),
                                ),
                                _ => (
                                    json_req(
                                        Method::POST,
                                        "/api/library/backup/create",
                                        json!({ "out_path": bad }),
                                        Some(auth),
                                    ),
                                    format!("POST backup/create out_path={bad:?}"),
                                ),
                            };
                            let (st, _, body) = send(&router, req).await;
                            (st, body, target)
                        }
                        6 => {
                            // Concurrent Studio revisions (mix of valid 250 and invalid 300)
                            let pause_ms = if step % 2 == 0 { 250 } else { 300 };
                            let (st, _, body) = send(
                                &router,
                                json_req(
                                    Method::POST,
                                    &format!("{jobs_path}/{job_id}/revisions"),
                                    json!({ "chunk_id": chunk_id, "pause_ms": pause_ms }),
                                    Some(auth),
                                ),
                            )
                            .await;
                            (st, body, format!("pause_ms={pause_ms}"))
                        }
                        7 => {
                            // Concurrent undo / redo
                            let op_name = if step % 2 == 0 { "undo" } else { "redo" };
                            let (st, _, body) = send(
                                &router,
                                empty_req(
                                    Method::POST,
                                    &format!("{jobs_path}/{job_id}/{op_name}"),
                                    Some(auth),
                                ),
                            )
                            .await;
                            (st, body, format!("op_name={op_name}"))
                        }
                        8 => {
                            // Unreachable/invalid Ollama URL probes
                            let url_probe = if step % 2 == 0 {
                                "http://169.254.169.254/latest/meta-data"
                            } else {
                                "http://127.0.0.1:1"
                            };
                            let (st, _, body) = send(
                                &router,
                                json_req(
                                    Method::POST,
                                    "/api/studio/voice/judge",
                                    json!({
                                        "use_ollama": false,
                                        "ollama_url": url_probe,
                                        "performance": {
                                            "sample_id": "chaos",
                                            "persona_id": "aha",
                                            "engine": "omnivoice",
                                            "synthesis_model": "k2-fsa/OmniVoice",
                                            "target_text": "Chaos test.",
                                            "ref_transcript": "Chaos test.",
                                            "metrics": {
                                                "speaker_cosine_similarity": 0.85,
                                                "whisper_wer": 0.05,
                                                "integrated_lufs": -18.0,
                                                "peak_dbfs": -1.5,
                                                "clipped_samples": 0,
                                                "duration_s": 4.0
                                            }
                                        }
                                    }),
                                    Some(auth),
                                ),
                            )
                            .await;
                            (st, body, format!("ollama_url={url_probe}"))
                        }
                        9 => {
                            // Member annotation create (isolated from admin)
                            let (st, _, body) = send(
                                &router,
                                json_req(
                                    Method::POST,
                                    &format!("/api/books/{book_id}/annotations"),
                                    json!({
                                        "chapter_index": 0,
                                        "start_offset": step,
                                        "end_offset": step + 3,
                                        "quote": format!("member-{tid}-{step}")
                                    }),
                                    Some(&member_auth),
                                ),
                            )
                            .await;
                            (st, body, String::new())
                        }
                        10 => {
                            // Unauthenticated probe must return 401 on protected endpoint
                            let (st, _, body) =
                                send(&router, empty_req(Method::GET, "/api/books", None)).await;
                            assert_eq!(st, StatusCode::UNAUTHORIZED, "unauth leak: {body}");
                            (st, body, String::new())
                        }
                        _ => {
                            // Valid read workload
                            let path = match step % 3 {
                                0 => "/api/books".to_string(),
                                1 => format!("/api/books/{book_id}/chapters/0"),
                                _ => "/api/health".to_string(),
                            };
                            let (st, _, b) = send(&router, empty_req(Method::GET, &path, Some(auth))).await;
                            (st, b, path)
                        }
                    };

                    assert!(
                        !st.is_server_error(),
                        "chaos worker {tid} step {step} (op={op}, admin={is_admin}, {detail}) returned HTTP {st}: {body}"
                    );
                }
            });
        }

        while let Some(res) = join_set.join_next().await {
            res.expect("chaos worker panicked");
        }
    };

    tokio::time::timeout(Duration::from_secs(60), run)
        .await
        .expect("multi-user chaos monkey deadlocked / timed out");

    // Verify admin private annotation still intact & post-chaos library check passes cleanly.
    let (st, _, ann_body) = send(
        &router,
        empty_req(
            Method::GET,
            &format!("/api/books/{book_id}/annotations"),
            Some(&admin_auth),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        ann_body.contains("ADMIN_PRIVATE_QUOTE_4421"),
        "admin annotation corrupted or lost during chaos!"
    );

    let (st, _, check_body) = send(
        &router,
        json_req(Method::POST, "/api/library/check", json!({}), Some(&admin_auth)),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "post-chaos library/check failed: {check_body}");
}
