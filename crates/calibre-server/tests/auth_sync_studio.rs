#![deny(warnings)]

use std::fs;
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use calibre_db::{Library, NewBook};
use calibre_formats::{
    Block, BlockKind, Chapter, Document, write_epub_file,
};
use calibre_server::ai_api::AiState;
use calibre_server::auth_db::AuthDb;
use calibre_server::{AppState, build_router};
use calibre_studio::{
    DEFAULT_AHA_PROFILE_ID, DistributionProfile, DownloadProgressFn,
    DownloadTransport, ModelError, ModelManager, builtin_model_catalog,
};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use sea_orm::ConnectionTrait;
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sea_orm::SqlxSqliteConnector;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;
use voicebox_core::async_trait;

struct OfflineDownloadTransport;

#[async_trait]
impl DownloadTransport for OfflineDownloadTransport {
    async fn download_hf_file(
        &self,
        _repo_id: &str,
        file: &str,
        part_path: &Path,
        _resume_from: u64,
        on_progress: DownloadProgressFn,
    ) -> Result<u64, ModelError> {
        let payload = format!("mock-weight-data-for-{file}");
        if let Some(parent) = part_path.parent() {
            fs::create_dir_all(parent).map_err(|e| ModelError::Io(e.to_string()))?;
        }
        fs::write(part_path, payload.as_bytes()).map_err(|e| ModelError::Io(e.to_string()))?;
        let len = payload.len() as u64;
        on_progress(len, Some(len));
        Ok(len)
    }

    async fn pull_ollama_tag(
        &self,
        _ollama_url: &str,
        tag: &str,
        on_progress: DownloadProgressFn,
    ) -> Result<String, ModelError> {
        on_progress(100, Some(100));
        Ok(format!("ollama://{tag}"))
    }

    async fn list_ollama_tags(&self, _ollama_url: &str) -> Result<Vec<String>, ModelError> {
        Ok(vec!["qwen3.8:27b".to_string()])
    }
}

struct AuthFixture {
    _dir: TempDir,
    state_dir: std::path::PathBuf,
    router: Router,
    book_id: i64,
    book_uuid: String,
}

async fn setup_auth_fixture(with_web_dir: bool) -> AuthFixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let lib_dir = dir.path().join("lib");
    let src_dir = dir.path().join("src");
    let state_dir = dir.path().join("state");
    fs::create_dir_all(&src_dir).expect("src dir");
    fs::create_dir_all(&state_dir).expect("state dir");

    let library = Library::create(&lib_dir).await.expect("create library");
    let epub_path = src_dir.join("studio.epub");
    let doc = Document::new(
        "The Sound of Stars",
        "epub",
        vec![Chapter::from_blocks(
            "Chapter 1",
            vec![
                Block::new("b1", BlockKind::Paragraph, "ch1.xhtml#0", "First line spoken aloud."),
                Block::new("b2", BlockKind::Paragraph, "ch1.xhtml#1", "Second line echoes gently."),
                Block::new("b3", BlockKind::Paragraph, "ch1.xhtml#2", "Third line closes the scene."),
            ],
        )],
    );
    write_epub_file(&doc, &epub_path).expect("write epub");

    let book = library
        .add_book(NewBook {
            title: "The Sound of Stars".into(),
            authors: vec!["Clara Vance".into()],
            tags: vec!["scifi".into()],
            format_files: vec![epub_path],
            ..Default::default()
        })
        .await
        .expect("add book");
    let book_uuid = book.uuid.clone().unwrap_or_else(|| "test-uuid-1234".into());

    let auth_db = Arc::new(AuthDb::open(&state_dir.join("auth.db")).await.expect("open auth.db"));

    let hf_cache = dir.path().join("hf-cache");
    let voicebox_dir = dir.path().join("voicebox");
    fs::create_dir_all(&hf_cache).expect("hf cache dir");
    fs::create_dir_all(&voicebox_dir).expect("voicebox dir");

    let manager = Arc::new(ModelManager::with_transport(
        hf_cache,
        "http://127.0.0.1:11434".to_string(),
        DistributionProfile::NonCommercial,
        builtin_model_catalog(),
        Arc::new(OfflineDownloadTransport),
    ));
    let ai_state = Arc::new(
        AiState::new(Some(state_dir.clone()))
            .with_model_manager(manager)
            .with_voicebox_data_dir(Some(voicebox_dir)),
    );

    let mut state = AppState::new(library, "Hosted Library")
        .with_state_dir(Some(state_dir.clone()))
        .with_ai_state(ai_state)
        .with_auth_db(auth_db)
        .with_auth_required(true);

    if with_web_dir {
        let web_dir = dir.path().join("web");
        fs::create_dir_all(&web_dir).expect("web dir");
        fs::write(web_dir.join("index.html"), "<!doctype html><html><body>SPA SHELL</body></html>")
            .expect("write index.html");
        fs::write(web_dir.join("app.js"), "console.log('calibre-spa');")
            .expect("write app.js");
        fs::write(web_dir.join("calibre_web_bg.wasm"), b"\x00asm\x01\x00\x00\x00")
            .expect("write wasm");
        state = state.with_web_dir(Some(web_dir));
    }

    let router = build_router(state);
    AuthFixture {
        _dir: dir,
        state_dir,
        router,
        book_id: book.id,
        book_uuid,
    }
}

async fn send(router: &Router, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let resp = router.clone().oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes()
        .to_vec();
    (status, headers, body)
}

fn json_req(method: Method, uri: &str, payload: Value, auth_header: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(auth) = auth_header {
        builder = builder.header(header::AUTHORIZATION, auth);
    }
    builder
        .body(Body::from(serde_json::to_vec(&payload).unwrap()))
        .unwrap()
}

fn basic_header(user: &str, pass: &str) -> String {
    format!("Basic {}", BASE64_STD.encode(format!("{user}:{pass}")))
}

#[tokio::test]
async fn auth_register_login_cookie_bearer_401_and_logout_flow() {
    let fx = setup_auth_fixture(false).await;

    // Health endpoint is public.
    let (status, _, body) = send(
        &fx.router,
        Request::builder().uri("/api/health").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let health: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(health["status"], "ok");

    // Unauthenticated API access is rejected with 401.
    let (status, _, _) = send(
        &fx.router,
        Request::builder().uri("/api/books").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // First registration bootstraps admin user.
    let (status, reg_headers, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "alice", "password": "secret-password-1" }),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let reg_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reg_json["user"]["username"], "alice");
    assert_eq!(reg_json["user"]["role"], "admin");
    let admin_token = reg_json["token"].as_str().unwrap().to_string();
    let set_cookie = reg_headers[header::SET_COOKIE].to_str().unwrap();
    assert!(set_cookie.contains("calibre_session="));
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));

    // Subsequent unauthenticated registration is rejected.
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "intruder", "password": "pw-test-1234" }),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Admin can register a member user.
    let (status, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "bob", "password": "bob-password-2", "role": "member" }),
            Some(&format!("Bearer {admin_token}")),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let bob_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(bob_json["user"]["role"], "member");
    let bob_token = bob_json["token"].as_str().unwrap().to_string();

    // Non-admin cannot register new users (403).
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "charlie", "password": "pw-test-1234" }),
            Some(&format!("Bearer {bob_token}")),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Wrong password rejected.
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/login",
            json!({ "username": "alice", "password": "wrong" }),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Valid login sets HttpOnly cookie and returns JWT.
    let (status, login_headers, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/login",
            json!({ "username": "alice", "password": "secret-password-1" }),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let login_json: Value = serde_json::from_slice(&body).unwrap();
    let login_token = login_json["token"].as_str().unwrap().to_string();
    let cookie_pair = login_headers[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    // Bearer token grants access to /api/books and /api/auth/me.
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .uri("/api/auth/me")
            .header(header::AUTHORIZATION, format!("Bearer {login_token}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let me: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(me["user"]["username"], "alice");

    // Cookie grants access to /api/books.
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .uri("/api/books")
            .header(header::COOKIE, &cookie_pair)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let books: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(books["total"], 1);

    // Logout revokes session in SeaORM and clears cookie.
    let (status, logout_headers, _) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/auth/logout")
            .header(header::AUTHORIZATION, format!("Bearer {login_token}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let clear_cookie = logout_headers[header::SET_COOKIE].to_str().unwrap();
    assert!(clear_cookie.contains("Max-Age=0"));

    // Revoked JWT is immediately rejected.
    let (status, _, _) = send(
        &fx.router,
        Request::builder()
            .uri("/api/books")
            .header(header::AUTHORIZATION, format!("Bearer {login_token}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn opds_basic_auth_challenge_and_access() {
    let fx = setup_auth_fixture(false).await;

    // Bootstrap user.
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "reader", "password": "opds-password" }),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // No credentials -> 401 with WWW-Authenticate: Basic.
    let (status, headers, _) = send(
        &fx.router,
        Request::builder().uri("/opds").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(
        headers[header::WWW_AUTHENTICATE]
            .to_str()
            .unwrap()
            .starts_with("Basic ")
    );

    // Invalid Basic credentials -> 401.
    let (status, _, _) = send(
        &fx.router,
        Request::builder()
            .uri("/opds/all")
            .header(header::AUTHORIZATION, basic_header("reader", "wrong"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Valid Basic credentials -> 200 Atom XML.
    let (status, headers, body) = send(
        &fx.router,
        Request::builder()
            .uri("/opds/all")
            .header(header::AUTHORIZATION, basic_header("reader", "opds-password"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("application/atom+xml")
    );
    let xml = String::from_utf8(body).unwrap();
    assert!(xml.contains("The Sound of Stars"));
}

#[tokio::test]
async fn whispersync_position_roundtrip_and_monotonic_guard() {
    let fx = setup_auth_fixture(false).await;

    // Register admin (alice) and member (bob).
    let (_, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "alice", "password": "pw1-test-1234" }),
            None,
        ),
    )
    .await;
    let alice_tok = serde_json::from_slice::<Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    let (_, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "bob", "password": "pw2-test-1234" }),
            Some(&format!("Bearer {alice_tok}")),
        ),
    )
    .await;
    let bob_tok = serde_json::from_slice::<Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    let uri = format!("/api/sync/position/{}", fx.book_uuid);

    // Initially empty.
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .uri(&uri)
            .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let initial: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(initial["positions"].as_array().unwrap().len(), 0);

    // Save position at t=2000 for faithful edition.
    let (status, _, body) = send(
        &fx.router,
        json_req(
            Method::PUT,
            &uri,
            json!({
                "edition": "faithful",
                "recording_sha256": "sha256:aaa",
                "source_anchor": "ch1.xhtml#1",
                "offset_ms": 42_000,
                "updated_at": "2026-12-24T12:00:00Z"
            }),
            Some(&format!("Bearer {alice_tok}")),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let res1: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(res1["applied"], true);
    assert_eq!(res1["position"]["offset_ms"], 42_000);

    // Older timestamp without force must NOT clobber newer state.
    let (status, _, body) = send(
        &fx.router,
        json_req(
            Method::PUT,
            &uri,
            json!({
                "edition": "faithful",
                "recording_sha256": "sha256:aaa",
                "source_anchor": "ch1.xhtml#0",
                "offset_ms": 1_000,
                "updated_at": "2026-12-24T11:00:00Z"
            }),
            Some(&format!("Bearer {alice_tok}")),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let res2: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(res2["applied"], false);
    assert_eq!(res2["position"]["offset_ms"], 42_000);

    // Older timestamp WITH force=true DOES overwrite.
    let (status, _, body) = send(
        &fx.router,
        json_req(
            Method::PUT,
            &uri,
            json!({
                "edition": "faithful",
                "recording_sha256": "sha256:aaa",
                "source_anchor": "ch1.xhtml#0",
                "offset_ms": 5_000,
                "updated_at": "2026-12-24T11:00:00Z",
                "force": true
            }),
            Some(&format!("Bearer {alice_tok}")),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let res3: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(res3["applied"], true);
    assert_eq!(res3["position"]["offset_ms"], 5_000);

    // Second edition coexists cleanly.
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::PUT,
            &uri,
            json!({
                "edition": "dramatized",
                "recording_sha256": "sha256:bbb",
                "source_anchor": "ch1.xhtml#2",
                "offset_ms": 99_000,
                "updated_at": "2026-12-24T13:00:00Z"
            }),
            Some(&format!("Bearer {alice_tok}")),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Alice sees both editions; Bob sees zero (user isolation).
    let (_, _, body) = send(
        &fx.router,
        Request::builder()
            .uri(&uri)
            .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let alice_positions: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(alice_positions["positions"].as_array().unwrap().len(), 2);

    let (_, _, body) = send(
        &fx.router,
        Request::builder()
            .uri(&uri)
            .header(header::AUTHORIZATION, format!("Bearer {bob_tok}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let bob_positions: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(bob_positions["positions"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn studio_sse_chunks_wav_audio_revisions_cast_and_pronunciations() {
    let fx = setup_auth_fixture(false).await;

    let (_, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "director", "password": "studio-password" }),
            None,
        ),
    )
    .await;
    let token = serde_json::from_slice::<Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let auth = format!("Bearer {token}");

    // Cast config round-trip and persistence.
    let cast_uri = format!("/api/books/{}/audiobook/cast", fx.book_id);
    let (status, _, body) = send(
        &fx.router,
        json_req(
            Method::PUT,
            &cast_uri,
            json!({
                "cast": [{ "speaker": "Clara", "voice_id": "voice-warm-01", "style": "reflective" }]
            }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let saved_cast: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(saved_cast["cast"][0]["speaker"], "Clara");
    assert!(
        fx.state_dir
            .join("studio")
            .join(fx.book_id.to_string())
            .join("cast.json")
            .is_file()
    );

    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .uri(&cast_uri)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["cast"][0]["voice_id"],
        "voice-warm-01"
    );

    // Pronunciations round-trip.
    let pron_uri = format!("/api/books/{}/audiobook/pronunciations", fx.book_id);
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::PUT,
            &pron_uri,
            json!({
                "pronunciations": [{ "term": "Vance", "phonetic": "VAHNS" }]
            }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .uri(&pron_uri)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["pronunciations"][0]["phonetic"],
        "VAHNS"
    );

    // Start async studio job.
    let jobs_uri = format!("/api/books/{}/audiobook/jobs", fx.book_id);
    let (status, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            &jobs_uri,
            json!({ "max_chunks": 3, "step_delay_ms": 2 }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let start_json: Value = serde_json::from_slice(&body).unwrap();
    let job_id = start_json["job_id"].as_str().unwrap().to_string();

    // Poll until job produces all 3 chunks.
    let chunks_uri = format!("{jobs_uri}/{job_id}/chunks");
    let mut chunks_json = Value::Null;
    for _ in 0..50 {
        let (status, _, body) = send(
            &fx.router,
            Request::builder()
                .uri(&chunks_uri)
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        chunks_json = serde_json::from_slice(&body).unwrap();
        if chunks_json["chunks"].as_array().unwrap().len() == 3
            && chunks_json["status"] == "completed"
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let chunks = chunks_json["chunks"].as_array().unwrap();
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks[0]["speaker"], "narrator");
    assert_eq!(chunks[0]["take_count"], 1);
    let first_chunk_id = chunks[0]["chunk_id"].as_str().unwrap().to_string();
    assert_eq!(chunks[0]["active_take_index"], 0);
    assert_eq!(chunks[0]["takes"].as_array().unwrap().len(), 1);
    assert_eq!(chunks_json["undo_depth"], 0);
    assert_eq!(chunks_json["redo_depth"], 0);

    // Inline WAV audio endpoint returns valid RIFF/WAVE bytes (24 kHz from voicebox-engines fixture).
    let audio_uri = format!("{chunks_uri}/{first_chunk_id}/audio");
    let (status, headers, wav_bytes_t0) = send(
        &fx.router,
        Request::builder()
            .uri(&audio_uri)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE].to_str().unwrap(), "audio/wav");
    assert!(wav_bytes_t0.len() > 44);
    assert_eq!(&wav_bytes_t0[0..4], b"RIFF");
    assert_eq!(&wav_bytes_t0[8..12], b"WAVE");

    // Submit live revision using shared calibre_studio::RevisionRequest DTO and verify take #2.
    let rev_uri = format!("{jobs_uri}/{job_id}/revisions");
    let (status, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            &rev_uri,
            json!({
                "chunk_id": first_chunk_id,
                "speaker": "Clara",
                "mood": "anger",
                "intensity": 2,
                "pace": "slow",
                "pause_ms": 250,
                "text_override": "First line spoken with urgency.",
                "reroll": true
            }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rev_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(rev_json["status"], "revising");

    // Read SSE stream and verify replay + live revision event.
    let events_uri = format!("{jobs_uri}/{job_id}/events");
    let sse_resp = fx
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri(&events_uri)
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("sse oneshot");
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert!(
        sse_resp.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("text/event-stream")
    );

    let mut data_stream = sse_resp.into_body().into_data_stream();
    let mut collected = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(std::time::Duration::from_millis(500), data_stream.next()).await {
            Ok(Some(Ok(chunk))) => {
                collected.push_str(&String::from_utf8_lossy(&chunk));
                if collected.contains("event: revision") {
                    break;
                }
            }
            _ => break,
        }
    }
    assert!(
        collected.contains("event: synthesis"),
        "expected synthesis event in SSE stream, got:\n{collected}"
    );
    assert!(
        collected.contains("event: complete"),
        "expected complete event in SSE stream, got:\n{collected}"
    );
    assert!(
        collected.contains("event: revision"),
        "expected revision event in SSE stream, got:\n{collected}"
    );
    assert!(collected.contains("First line spoken with urgency."));

    // Verify take #2 recorded and take #1 preserved.
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .uri(&chunks_uri)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let updated_chunks: Value = serde_json::from_slice(&body).unwrap();
    let c0 = &updated_chunks["chunks"][0];
    assert_eq!(c0["speaker"], "Clara");
    assert_eq!(c0["take_count"], 2);
    assert_eq!(c0["active_take_index"], 1);
    assert_eq!(c0["mood"], "anger");
    assert_eq!(c0["intensity"], 2);
    assert_eq!(c0["pace"], "slow");
    assert_eq!(c0["pause_ms"], 250);
    assert_eq!(c0["takes"].as_array().unwrap().len(), 2);

    // Audition take 1 explicitly via ?take=1 and confirm valid WAV distinct from take 0.
    let (status, _, wav_bytes_t1) = send(
        &fx.router,
        Request::builder()
            .uri(format!("{audio_uri}?take=1"))
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&wav_bytes_t1[0..4], b"RIFF");
    assert_ne!(wav_bytes_t0, wav_bytes_t1, "take 1 WAV should differ from take 0");

    // A/B select-take -> switch back to take 0.
    let select_uri = format!("{chunks_uri}/{first_chunk_id}/select-take");
    let (status, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            &select_uri,
            json!({ "take_index": 0 }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let sel_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(sel_json["chunk"]["active_take_index"], 0);
    let undo_after_select = sel_json["undo_depth"].as_u64().unwrap();
    assert!(undo_after_select >= 1);

    // Undo reverts active_take_index back to 1.
    let undo_uri = format!("{jobs_uri}/{job_id}/undo");
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(&undo_uri)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let undo_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(undo_json["ok"], true);
    assert_eq!(undo_json["chunks"][0]["active_take_index"], 1);
    assert_eq!(undo_json["redo_depth"], 1);

    // Redo re-applies active_take_index = 0.
    let redo_uri = format!("{jobs_uri}/{job_id}/redo");
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(&redo_uri)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let redo_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(redo_json["ok"], true);
    assert_eq!(redo_json["chunks"][0]["active_take_index"], 0);
    assert_eq!(redo_json["redo_depth"], 0);
}

#[tokio::test]
async fn spa_static_hosting_and_api_404_isolation() {
    let fx = setup_auth_fixture(true).await;

    // Static JS and WASM assets are served publicly with proper MIME types.
    let (status, headers, body) = send(
        &fx.router,
        Request::builder().uri("/app.js").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("javascript")
    );
    assert!(String::from_utf8(body).unwrap().contains("calibre-spa"));

    let (status, headers, body) = send(
        &fx.router,
        Request::builder()
            .uri("/calibre_web_bg.wasm")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("application/wasm")
    );
    assert_eq!(&body[0..4], b"\x00asm");

    // Client-side SPA route falls back to index.html.
    let (status, headers, body) = send(
        &fx.router,
        Request::builder()
            .uri("/books/42/studio")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("text/html")
    );
    assert!(String::from_utf8(body).unwrap().contains("SPA SHELL"));

    // Unmatched /api route returns 401 (auth enforced) or 404 JSON when authenticated.
    let (status, _, _) = send(
        &fx.router,
        Request::builder()
            .uri("/api/nonexistent")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (_, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "spa-user", "password": "pw-test-1234" }),
            None,
        ),
    )
    .await;
    let tok = serde_json::from_slice::<Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, headers, body) = send(
        &fx.router,
        Request::builder()
            .uri("/api/nonexistent")
            .header(header::AUTHORIZATION, format!("Bearer {tok}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("application/json")
    );
    assert!(!String::from_utf8(body).unwrap().contains("SPA SHELL"));
}

#[tokio::test]
async fn ai_config_models_commercial_gate_and_voicebox_aha_fallback() {
    let fx = setup_auth_fixture(false).await;

    // Register admin and login.
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "ai-admin", "password": "ai-password" }),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/auth/login",
            json!({ "username": "ai-admin", "password": "ai-password" }),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token = serde_json::from_slice::<Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let auth = format!("Bearer {token}");

    // GET /api/ai/config returns valid defaults.
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .uri("/api/ai/config")
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mut cfg: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(cfg["distribution_profile"], "non_commercial");
    assert_eq!(cfg["default_voice_id"], calibre_studio::DEFAULT_DESIGN_VOICE_ID);

    // GET /api/ai/models lists all 9 catalog models with live scan state.
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .uri("/api/ai/models")
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let models_json: Value = serde_json::from_slice(&body).unwrap();
    let models = models_json["models"].as_array().unwrap();
    assert!(models.len() >= 18, "expected >= 18 models, got {}", models.len());
    let ids: Vec<&str> = models
        .iter()
        .map(|m| m["spec"]["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&calibre_studio::DEFAULT_DESIGN_HF_REPO));
    assert!(ids.contains(&"Qwen/Qwen3-TTS-12Hz-1.7B-Base"));
    assert!(ids.contains(&"Qwen/Qwen3-TTS-12Hz-0.6B-Base"));
    assert!(ids.contains(&"k2-fsa/OmniVoice"));
    assert!(ids.contains(&"kokoro-82m"));
    assert!(ids.contains(&"openai/whisper-base"));
    assert!(ids.contains(&"openai/whisper-large-v3-turbo"));
    assert!(ids.contains(&"openai/whisper-tiny"));
    assert!(ids.contains(&"MobiusDevelopment/Qwen4-35B-A3B-Uncensored-A8E4-128K"));
    assert!(ids.contains(&"hf.co/MobiusDevelopment/Qwen4-35B-A3B-Uncensored-A8E4-128K"));
    assert!(ids.contains(&"MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K:latest"));
    assert!(ids.contains(&"qwen3.8:27b"));
    assert!(ids.contains(&"gemma4:31b"));
    assert!(ids.contains(&"mistral-small3.2:24b"));
    assert!(ids.contains(&"deepseek-r1:32b"));
    assert!(ids.contains(&"phi4:14b"));

    // qwen3.8:27b detected from offline transport list_ollama_tags.
    let qwen38 = models
        .iter()
        .find(|m| m["spec"]["id"] == "qwen3.8:27b")
        .unwrap();
    assert_eq!(qwen38["state"]["state"], "downloaded");

    // GET /api/ai/voices without voicebox.db still guarantees default Aha fallback.
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .uri("/api/ai/voices")
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let voices_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        voices_json["default_voice"]["id"],
        calibre_studio::DEFAULT_DESIGN_VOICE_ID
    );
    assert!(
        voices_json["default_voice"]["name"]
            .as_str()
            .unwrap()
            .contains("Design")
    );
    assert_eq!(voices_json["default_voice"]["is_default_aha"], true);
    assert!(
        voices_json["voices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == calibre_studio::DEFAULT_DESIGN_VOICE_ID
                || v["id"] == DEFAULT_AHA_PROFILE_ID)
    );

    // Seed a Voicebox SQLite DB via SeaORM/sqlx and verify SeaORM reads custom profile + keeps Aha fallback.
    let vb_db = fx._dir.path().join("voicebox").join("voicebox.db");
    let opts = SqliteConnectOptions::new()
        .filename(&vb_db)
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .expect("create voicebox.db");
    let conn = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);
    conn.execute_unprepared(
        "CREATE TABLE profiles (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT,
            language TEXT,
            avatar_path TEXT,
            voice_type TEXT,
            preset_engine TEXT,
            preset_voice_id TEXT,
            design_prompt TEXT,
            default_engine TEXT,
            default_model_size TEXT,
            personality TEXT,
            dub_project_id TEXT,
            created_at TEXT,
            updated_at TEXT
        );
        CREATE TABLE profile_samples (
            id TEXT PRIMARY KEY,
            profile_id TEXT NOT NULL,
            audio_path TEXT NOT NULL,
            reference_text TEXT NOT NULL
        );
        CREATE TABLE generations (
            id TEXT PRIMARY KEY,
            profile_id TEXT NOT NULL
        );
        INSERT INTO profiles (id, name, language, voice_type, default_engine)
        VALUES ('custom-voice-1', 'Custom Narrator', 'en', 'cloned', 'qwen3_tts_1_7b');
        INSERT INTO profile_samples (id, profile_id, audio_path, reference_text)
        VALUES ('s1', 'custom-voice-1', 'samples/custom.wav', 'hello world');",
    )
    .await
    .expect("seed voicebox.db");
    drop(conn);

    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .uri("/api/ai/voices")
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let voices_json: Value = serde_json::from_slice(&body).unwrap();
    let vlist = voices_json["voices"].as_array().unwrap();
    assert!(vlist.iter().any(|v| v["id"] == "custom-voice-1"));
    assert!(vlist.iter().any(|v| v["id"] == calibre_studio::DEFAULT_DESIGN_VOICE_ID
        || v["id"] == DEFAULT_AHA_PROFILE_ID));

    // Switch to Commercial profile via PUT /api/ai/config and verify persistence + 403 gate.
    cfg["distribution_profile"] = json!("commercial");
    let (status, _, body) = send(
        &fx.router,
        json_req(Method::PUT, "/api/ai/config", cfg.clone(), Some(&auth)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["distribution_profile"],
        "commercial"
    );
    assert!(fx.state_dir.join("ai_config.json").is_file());

    // Fail-closed 403 for both percent-encoded and unencoded OmniVoice download under Commercial profile.
    for uri in [
        "/api/ai/models/k2-fsa%2FOmniVoice/download",
        "/api/ai/models/k2-fsa/OmniVoice/download",
    ] {
        let (status, _, body) = send(
            &fx.router,
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "expected 403 for {uri}");
        let err: Value = serde_json::from_slice(&body).unwrap();
        assert!(err["error"].as_str().unwrap().contains("non-commercial"));
    }

    // Switching back to NonCommercial allows OmniVoice download cleanly.
    cfg["distribution_profile"] = json!("non_commercial");
    let (status, _, _) = send(
        &fx.router,
        json_req(Method::PUT, "/api/ai/config", cfg, Some(&auth)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/ai/models/k2-fsa%2FOmniVoice/download")
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let dl: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(dl["spec"]["id"], "k2-fsa/OmniVoice");
    assert_eq!(dl["state"]["state"], "downloaded");
}

#[tokio::test]
async fn annotations_crud_markdown_export_in_book_search_and_spoiler_safe_fictionary() {
    let dir = tempfile::tempdir().expect("tempdir");
    let lib_dir = dir.path().join("lib");
    let src_dir = dir.path().join("src");
    let state_dir = dir.path().join("state");
    fs::create_dir_all(&src_dir).expect("src dir");
    fs::create_dir_all(&state_dir).expect("state dir");

    let library = Library::create(&lib_dir).await.expect("create library");
    let epub_path = src_dir.join("citadel.epub");
    let doc = Document::new(
        "Chronicles of the Citadel",
        "epub",
        vec![
            Chapter::from_blocks(
                "Chapter 1: The Gate",
                vec![
                    Block::new(
                        "c1-0",
                        BlockKind::Paragraph,
                        "ch1.xhtml#0",
                        "Elena walked beneath the amber arches of the Citadel at dawn.",
                    ),
                    Block::new(
                        "c1-1",
                        BlockKind::Paragraph,
                        "ch1.xhtml#1",
                        "The lantern keeper nodded to Elena before closing the gate.",
                    ),
                ],
            ),
            Chapter::from_blocks(
                "Chapter 2: The Envoy",
                vec![
                    Block::new(
                        "c2-0",
                        BlockKind::Paragraph,
                        "ch2.xhtml#0",
                        "Marcus arrived in the courtyard carrying a sealed dispatch.",
                    ),
                    Block::new(
                        "c2-1",
                        BlockKind::Paragraph,
                        "ch2.xhtml#1",
                        "Rumors of betrayal in the Citadel echoed down every hallway.",
                    ),
                ],
            ),
            Chapter::from_blocks(
                "Chapter 3: The Verdict",
                vec![
                    Block::new(
                        "c3-0",
                        BlockKind::Paragraph,
                        "ch3.xhtml#0",
                        "The Sovereign revealed that Marcus had forged the seal.",
                    ),
                    Block::new(
                        "c3-1",
                        BlockKind::Paragraph,
                        "ch3.xhtml#1",
                        "Elena watched the Citadel bells ring across the valley.",
                    ),
                ],
            ),
        ],
    );
    write_epub_file(&doc, &epub_path).expect("write epub");

    let book = library
        .add_book(NewBook {
            title: "Chronicles of the Citadel".into(),
            authors: vec!["Aria Thorne".into()],
            tags: vec!["fantasy".into()],
            format_files: vec![epub_path],
            ..Default::default()
        })
        .await
        .expect("add book");

    let auth_db = Arc::new(AuthDb::open(&state_dir.join("auth.db")).await.expect("open auth.db"));
    let state = AppState::new(library, "Reader Test Library")
        .with_state_dir(Some(state_dir))
        .with_auth_db(auth_db)
        .with_auth_required(true);
    let router = build_router(state);

    // Bootstrap admin (alice) and member (bob).
    let (_, _, body) = send(
        &router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "alice", "password": "alice-password" }),
            None,
        ),
    )
    .await;
    let alice_tok = serde_json::from_slice::<Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let alice_auth = format!("Bearer {alice_tok}");

    let (_, _, body) = send(
        &router,
        json_req(
            Method::POST,
            "/api/auth/register",
            json!({ "username": "bob", "password": "bob-password", "role": "member" }),
            Some(&alice_auth),
        ),
    )
    .await;
    let bob_tok = serde_json::from_slice::<Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let bob_auth = format!("Bearer {bob_tok}");

    // Seed Studio cast so Fictionary enriches character entries.
    let cast_uri = format!("/api/books/{}/audiobook/cast", book.id);
    let (status, _, _) = send(
        &router,
        json_req(
            Method::PUT,
            &cast_uri,
            json!({
                "cast": [
                    { "speaker": "Elena", "aliases": ["keeper's friend"], "style": "lead narrator" },
                    { "speaker": "Marcus", "aliases": ["the envoy"], "style": "baritone" },
                    { "speaker": "Sovereign", "aliases": [], "style": "commanding" }
                ]
            }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let ann_uri = format!("/api/books/{}/annotations", book.id);
    let export_uri = format!("{ann_uri}/export.md");
    let search_uri = format!("/api/books/{}/search", book.id);
    let fict_uri = format!("/api/books/{}/fictionary", book.id);

    // Unauthenticated requests rejected with 401.
    for uri in [&ann_uri, &export_uri, &format!("{search_uri}?q=citadel"), &format!("{fict_uri}?q=Elena&max_chapter=0")] {
        let (status, _, _) = send(&router, Request::builder().uri(uri).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "expected 401 for {uri}");
    }

    // Invalid color / kind / offsets rejected with 400.
    let (status, _, _) = send(
        &router,
        json_req(
            Method::POST,
            &ann_uri,
            json!({ "chapter_index": 0, "start_offset": 0, "end_offset": 10, "color": "purple", "kind": "highlight" }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _, _) = send(
        &router,
        json_req(
            Method::POST,
            &ann_uri,
            json!({ "chapter_index": 0, "start_offset": 20, "end_offset": 5, "color": "yellow", "kind": "highlight" }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Create yellow highlight with margin note, blue bookmark, green note, pink highlight.
    let (status, _, body) = send(
        &router,
        json_req(
            Method::POST,
            &ann_uri,
            json!({
                "chapter_index": 0,
                "start_offset": 0,
                "end_offset": 62,
                "color": "yellow",
                "kind": "highlight",
                "quote": "Elena walked beneath the amber arches of the Citadel at dawn.",
                "note": "Opening visual motif: dawn & amber."
            }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let hl1_id = serde_json::from_slice::<Value>(&body).unwrap()["annotation"]["id"]
        .as_i64()
        .unwrap();

    let (status, _, body) = send(
        &router,
        json_req(
            Method::POST,
            &ann_uri,
            json!({
                "chapter_index": 1,
                "start_offset": 0,
                "end_offset": 15,
                "color": "blue",
                "kind": "bookmark",
                "quote": "Marcus arrived in the courtyard",
                "note": "Resume here tomorrow"
            }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let bm_id = serde_json::from_slice::<Value>(&body).unwrap()["annotation"]["id"]
        .as_i64()
        .unwrap();

    let (status, _, _) = send(
        &router,
        json_req(
            Method::POST,
            &ann_uri,
            json!({
                "chapter_index": 1,
                "start_offset": 40,
                "end_offset": 90,
                "color": "pink",
                "kind": "note",
                "quote": "Rumors of betrayal in the Citadel",
                "note": "Foreshadowing for ch. 3"
            }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Alice lists 3 annotations in chapter/offset order; Bob sees 0 (user isolation).
    let (status, _, body) = send(
        &router,
        Request::builder()
            .uri(&ann_uri)
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let list: Value = serde_json::from_slice(&body).unwrap();
    let items = list["annotations"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["id"], hl1_id);
    assert_eq!(items[0]["color"], "yellow");
    assert_eq!(items[1]["kind"], "bookmark");
    assert_eq!(items[2]["color"], "pink");

    let (status, _, body) = send(
        &router,
        Request::builder()
            .uri(&ann_uri)
            .header(header::AUTHORIZATION, &bob_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["annotations"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // Bob cannot delete Alice's annotation (404).
    let (status, _, _) = send(
        &router,
        Request::builder()
            .method(Method::DELETE)
            .uri(format!("{ann_uri}/{hl1_id}"))
            .header(header::AUTHORIZATION, &bob_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Markdown / Obsidian export contains frontmatter, chapter headings, blockquotes, tags, notes.
    let (status, headers, body) = send(
        &router,
        Request::builder()
            .uri(&export_uri)
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("text/markdown")
    );
    let md = String::from_utf8(body).unwrap();
    assert!(md.starts_with("---\n"));
    assert!(md.contains("# Chronicles of the Citadel"));
    assert!(md.contains("Aria Thorne"));
    assert!(md.contains("## Chapter 1: The Gate"));
    assert!(md.contains("## Chapter 2: The Envoy"));
    assert!(md.contains("> Elena walked beneath the amber arches of the Citadel at dawn."));
    assert!(md.contains("#highlight/yellow"));
    assert!(md.contains("#bookmark/blue"));
    assert!(md.contains("**Note:** Opening visual motif: dawn & amber."));

    // Alice deletes bookmark -> 200, repeating delete -> 404.
    let (status, _, _) = send(
        &router,
        Request::builder()
            .method(Method::DELETE)
            .uri(format!("{ann_uri}/{bm_id}"))
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = send(
        &router,
        Request::builder()
            .method(Method::DELETE)
            .uri(format!("{ann_uri}/{bm_id}"))
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // In-book full-text search across all chapters.
    let (status, _, _) = send(
        &router,
        Request::builder()
            .uri(format!("{search_uri}?q="))
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _, body) = send(
        &router,
        Request::builder()
            .uri(format!("{search_uri}?q=citadel"))
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let sr: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(sr["total"], 3);
    let hits = sr["results"].as_array().unwrap();
    assert_eq!(hits[0]["chapter_index"], 0);
    assert_eq!(hits[1]["chapter_index"], 1);
    assert_eq!(hits[2]["chapter_index"], 2);
    assert!(hits[0]["snippet"].as_str().unwrap().contains("Citadel"));
    assert_eq!(hits[0]["snippet_match"], "Citadel");

    // Spoiler-safe Fictionary lookup: Marcus does NOT appear in ch 0 -> 0 entries!
    let (status, _, body) = send(
        &router,
        Request::builder()
            .uri(format!("{fict_uri}?q=Marcus&max_chapter=0"))
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let f0_marcus: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(f0_marcus["total"], 0);
    assert_eq!(f0_marcus["max_chapter"], 0);
    let f0_raw = String::from_utf8(body).unwrap();
    assert!(!f0_raw.contains("forged"));
    assert!(!f0_raw.contains("betrayal"));

    // At max_chapter=1, Marcus appears ONLY in chapter 1 (zero leak of ch 2 "forged the seal"!).
    let (status, _, body) = send(
        &router,
        Request::builder()
            .uri(format!("{fict_uri}?q=Marcus&max_chapter=1"))
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let f1_raw = String::from_utf8(body.clone()).unwrap();
    assert!(!f1_raw.contains("forged"), "future chapter spoiler leaked: {f1_raw}");
    let f1_marcus: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(f1_marcus["total"], 1);
    let marcus_entry = &f1_marcus["entries"][0];
    assert_eq!(marcus_entry["role"], "cast");
    assert_eq!(marcus_entry["first_seen_chapter"], 1);
    assert_eq!(marcus_entry["occurrence_count"], 1);
    assert!(
        marcus_entry["occurrences"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o["chapter_index"].as_u64().unwrap() <= 1)
    );

    // At max_chapter=2, Marcus now includes both chapter 1 and chapter 2 occurrences!
    let (status, _, body) = send(
        &router,
        Request::builder()
            .uri(format!("{fict_uri}?q=Marcus&max_chapter=2"))
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let f2_marcus: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(f2_marcus["entries"][0]["occurrence_count"], 2);

    // Sovereign only appears in ch 2 -> hidden at max_chapter=1, revealed at max_chapter=2!
    let (status, _, body) = send(
        &router,
        Request::builder()
            .uri(format!("{fict_uri}?q=Sovereign&max_chapter=1"))
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["total"], 0);

    let (status, _, body) = send(
        &router,
        Request::builder()
            .uri(format!("{fict_uri}?q=Sovereign&max_chapter=2"))
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let f2_sov: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(f2_sov["total"], 1);
    assert_eq!(f2_sov["entries"][0]["first_seen_chapter"], 2);

    // Non-cast term fallback ("lantern") works strictly within max_chapter.
    let (status, _, body) = send(
        &router,
        Request::builder()
            .uri(format!("{fict_uri}?q=lantern&max_chapter=0"))
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let f0_term: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(f0_term["total"], 1);
    assert_eq!(f0_term["entries"][0]["role"], "term");
    assert_eq!(f0_term["entries"][0]["occurrence_count"], 1);
}
