#![deny(warnings)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use genesis_db::{Library, NewBook};
use genesis_formats::{Block, BlockKind, Chapter, Document, write_epub_file};
use genesis_server::ai_api::AiState;
use genesis_server::auth_db::AuthDb;
use genesis_server::{AppState, build_router};
use genesis_studio::voice_cloning::{decode_wav_mono, encode_wav_pcm16_mono};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

struct TestFixture {
    _dir: TempDir,
    state_dir: PathBuf,
    router: Router,
    book_id: i64,
}

async fn setup_fixture() -> TestFixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let lib_dir = dir.path().join("lib");
    let src_dir = dir.path().join("src");
    let state_dir = dir.path().join("state");
    let voicebox_dir = dir.path().join("voicebox");
    fs::create_dir_all(&src_dir).expect("src dir");
    fs::create_dir_all(&state_dir).expect("state dir");
    fs::create_dir_all(&voicebox_dir).expect("voicebox dir");

    let library = Library::create(&lib_dir).await.expect("create library");
    let epub_path = src_dir.join("studio_flow.epub");
    let doc = Document::new(
        "Echoes of Meridian",
        "epub",
        vec![Chapter::from_blocks(
            "Chapter 1",
            vec![
                Block::new(
                    "b1",
                    BlockKind::Paragraph,
                    "ch1.xhtml#0",
                    "Morning fog drifted across the harbor stones.",
                ),
                Block::new(
                    "b2",
                    BlockKind::Paragraph,
                    "ch1.xhtml#1",
                    "Clara checked the brass compass beside the lantern.",
                ),
                Block::new(
                    "b3",
                    BlockKind::Paragraph,
                    "ch1.xhtml#2",
                    "Far beyond the breakwater, a single bell tolled.",
                ),
            ],
        )],
    );
    write_epub_file(&doc, &epub_path).expect("write epub");

    let book = library
        .add_book(NewBook {
            title: "Echoes of Meridian".into(),
            authors: vec!["Nora Vance".into()],
            tags: vec!["mystery".into()],
            format_files: vec![epub_path],
            ..Default::default()
        })
        .await
        .expect("add book");

    let auth_db = Arc::new(
        AuthDb::open(&state_dir.join("auth.db"))
            .await
            .expect("open auth.db"),
    );
    let ai_state =
        Arc::new(AiState::new(Some(state_dir.clone())).with_voicebox_data_dir(Some(voicebox_dir)));

    let state = AppState::new(library, "Voices & Studio Test Library")
        .with_state_dir(Some(state_dir.clone()))
        .with_ai_state(ai_state)
        .with_auth_db(auth_db)
        .with_auth_required(true);

    TestFixture {
        _dir: dir,
        state_dir,
        router: build_router(state),
        book_id: book.id,
    }
}

async fn send(router: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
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

async fn register_user(
    router: &Router,
    username: &str,
    password: &str,
    role: Option<&str>,
    admin_auth: Option<&str>,
) -> String {
    let mut body = json!({
        "username": username,
        "password": password,
    });
    if let Some(r) = role {
        body["role"] = json!(r);
    }
    let (status, _, bytes) = send(
        router,
        json_req(Method::POST, "/api/auth/register", body, admin_auth),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "register {username} failed");
    let parsed: Value = serde_json::from_slice(&bytes).expect("register json");
    let token = parsed["token"].as_str().expect("token").to_string();
    format!("Bearer {token}")
}

fn synthetic_wav_bytes(duration_s: f32, sample_rate: u32, freq_hz: f32) -> Vec<u8> {
    let count = (duration_s * sample_rate as f32).round() as usize;
    let samples: Vec<f32> = (0..count)
        .map(|i| {
            let t = i as f32 / sample_rate as f32;
            (t * 2.0 * std::f32::consts::PI * freq_hz).sin() * 0.4
        })
        .collect();
    encode_wav_pcm16_mono(&samples, sample_rate)
}

fn assert_valid_nonzero_wav(bytes: &[u8], expected_sr: u32) {
    assert!(bytes.len() > 44, "WAV too short: {} bytes", bytes.len());
    assert_eq!(&bytes[0..4], b"RIFF", "missing RIFF header");
    assert_eq!(&bytes[8..12], b"WAVE", "missing WAVE header");
    let (samples, sr) = decode_wav_mono(bytes).expect("decode wav");
    assert_eq!(sr, expected_sr, "unexpected sample rate");
    assert!(!samples.is_empty(), "decoded PCM samples empty");
    let max_abs = samples.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));
    assert!(
        max_abs > 1e-4,
        "expected non-zero PCM energy in WAV, max_abs={max_abs}"
    );
}

#[tokio::test]
async fn voices_and_studio_routes_require_auth_when_enabled() {
    let fx = setup_fixture().await;

    let checks: Vec<(Method, String, Option<Value>)> = vec![
        (Method::GET, "/api/ai/voices/prompts".into(), None),
        (
            Method::POST,
            "/api/ai/voices/clone".into(),
            Some(json!({ "name": "Test", "samples": [] })),
        ),
        (
            Method::POST,
            "/api/ai/voices/user-missing/samples".into(),
            Some(json!({ "label": "s1", "audio_wav_base64": "" })),
        ),
        (
            Method::POST,
            "/api/ai/voices/user-missing/preview".into(),
            Some(json!({ "text": "Hello" })),
        ),
        (
            Method::POST,
            "/api/tts/speak".into(),
            Some(json!({ "text": "Hello" })),
        ),
        (
            Method::DELETE,
            "/api/ai/voices/user-missing".into(),
            None,
        ),
        (
            Method::POST,
            format!("/api/books/{}/audiobook/jobs", fx.book_id),
            Some(json!({})),
        ),
        (
            Method::GET,
            format!("/api/books/{}/audiobook/jobs/job-1/chunks", fx.book_id),
            None,
        ),
        (
            Method::GET,
            format!("/api/books/{}/audiobook/jobs/job-1/events", fx.book_id),
            None,
        ),
        (
            Method::GET,
            format!(
                "/api/books/{}/audiobook/jobs/job-1/chunks/c0/audio",
                fx.book_id
            ),
            None,
        ),
        (
            Method::POST,
            format!("/api/books/{}/audiobook/jobs/job-1/revisions", fx.book_id),
            Some(json!({ "chunk_id": "c0" })),
        ),
        (
            Method::POST,
            format!(
                "/api/books/{}/audiobook/jobs/job-1/chunks/c0/select-take",
                fx.book_id
            ),
            Some(json!({ "take_index": 0 })),
        ),
        (
            Method::POST,
            format!("/api/books/{}/audiobook/jobs/job-1/undo", fx.book_id),
            None,
        ),
        (
            Method::POST,
            format!("/api/books/{}/audiobook/jobs/job-1/redo", fx.book_id),
            None,
        ),
    ];

    for (method, uri, body) in checks {
        let req = match body {
            Some(payload) => json_req(method.clone(), &uri, payload, None),
            None => Request::builder()
                .method(method.clone())
                .uri(&uri)
                .body(Body::empty())
                .expect("req"),
        };
        let (status, _, _) = send(&fx.router, req).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "expected 401 for unauthenticated {method} {uri}"
        );
    }
}

#[tokio::test]
async fn voices_full_crud_preview_speak_and_user_isolation() {
    let fx = setup_fixture().await;
    let alice_auth = register_user(&fx.router, "alice", "alice-pass-1", None, None).await;
    let bob_auth = register_user(
        &fx.router,
        "bob",
        "bob-pass-2",
        Some("member"),
        Some(&alice_auth),
    )
    .await;

    // 1. GET /api/ai/voices/prompts
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .uri("/api/ai/voices/prompts")
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .expect("prompts req"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let prompts_json: Value = serde_json::from_slice(&body).expect("prompts json");
    let prompts = prompts_json["prompts"].as_array().expect("prompts array");
    assert_eq!(prompts.len(), 3);
    for prompt in prompts {
        assert!(!prompt["id"].as_str().unwrap().is_empty());
        assert!(!prompt["title"].as_str().unwrap().is_empty());
        assert!(!prompt["mood"].as_str().unwrap().is_empty());
        assert!(!prompt["text"].as_str().unwrap().is_empty());
        assert!(prompt["approx_secs"].as_u64().unwrap() > 0);
    }

    // 2. POST /api/ai/voices/clone
    let wav_sample_1 = synthetic_wav_bytes(1.0, 24_000, 220.0);
    let (status, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/ai/voices/clone",
            json!({
                "name": "Alice Warm Narrator",
                "description": "Soft evening reading voice",
                "language": "en",
                "engine_target": "both",
                "set_as_default": true,
                "samples": [
                    {
                        "label": "Warm Take 1",
                        "audio_wav_base64": BASE64_STD.encode(&wav_sample_1),
                        "transcript": "Morning fog drifted across the harbor."
                    }
                ]
            }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "clone failed: {}",
        String::from_utf8_lossy(&body)
    );
    let clone_json: Value = serde_json::from_slice(&body).expect("clone json");
    let voice = &clone_json["voice"];
    let voice_id = voice["id"].as_str().expect("voice id").to_string();
    assert!(voice_id.starts_with("user-"));
    assert_eq!(voice["name"], "Alice Warm Narrator");
    assert_eq!(voice["language"], "en");
    assert_eq!(voice["sample_count"], 1);
    assert_eq!(voice["is_user_created"], true);
    assert_eq!(voice["is_default"], true);
    assert_eq!(
        voice["supported_engines"],
        json!(["omnivoice", "qwen3_tts_1_7b", "qwen3_tts_0_6b"])
    );
    let initial_sha = voice["sha256"].as_str().expect("sha256").to_string();
    let initial_dur = voice["total_duration_secs"].as_f64().expect("duration");
    assert!(initial_dur >= 0.9);
    let composite_path = PathBuf::from(voice["sample_path"].as_str().expect("sample_path"));
    assert!(composite_path.is_file());
    let composite_bytes = fs::read(&composite_path).expect("read composite");
    assert_valid_nonzero_wav(&composite_bytes, 24_000);

    // 3. POST /api/ai/voices/{id}/samples (including 44.1 kHz resampling + data URI prefix)
    let wav_sample_2 = synthetic_wav_bytes(0.8, 44_100, 330.0);
    let samples_uri = format!("/api/ai/voices/{voice_id}/samples");

    // Cross-user isolation: Bob cannot attach samples to Alice's voice.
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            &samples_uri,
            json!({
                "label": "intruder",
                "audio_wav_base64": BASE64_STD.encode(&wav_sample_2),
            }),
            Some(&bob_auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Unknown voice ID returns 404.
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/ai/voices/user-does-not-exist/samples",
            json!({
                "label": "missing",
                "audio_wav_base64": BASE64_STD.encode(&wav_sample_2),
            }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Valid append by Alice rebuilds composite.wav with 200 ms gap.
    let (status, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            &samples_uri,
            json!({
                "label": "Expressive Take 2",
                "audio_wav_base64": format!("data:audio/wav;base64,{}", BASE64_STD.encode(&wav_sample_2)),
                "transcript": "Clara checked the brass compass."
            }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "add sample failed: {}",
        String::from_utf8_lossy(&body)
    );
    let updated: Value = serde_json::from_slice(&body).expect("updated json");
    assert_eq!(updated["voice"]["sample_count"], 2);
    assert_ne!(updated["voice"]["sha256"].as_str().unwrap(), initial_sha);
    let updated_dur = updated["voice"]["total_duration_secs"].as_f64().unwrap();
    assert!(
        updated_dur > initial_dur + 0.8,
        "expected duration growth after appending 0.8s + 0.2s gap: {initial_dur} -> {updated_dur}"
    );
    let transcript = updated["voice"]["transcript"].as_str().unwrap();
    assert!(transcript.contains("Morning fog drifted"));
    assert!(transcript.contains("Clara checked the brass compass"));
    let rebuilt_bytes = fs::read(&composite_path).expect("read rebuilt composite");
    assert_valid_nonzero_wav(&rebuilt_bytes, 24_000);

    // 4. POST /api/ai/voices/{id}/preview
    let preview_uri = format!("/api/ai/voices/{voice_id}/preview");

    // Empty body uses default text & configured engine.
    let (status, headers, wav_default) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(&preview_uri)
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .expect("empty preview req"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE].to_str().unwrap(), "audio/wav");
    assert_eq!(headers[header::CACHE_CONTROL].to_str().unwrap(), "no-store");
    assert_valid_nonzero_wav(&wav_default, 24_000);

    // Explicit engine variants work cleanly offline.
    for engine in ["omnivoice", "qwen3_tts_1_7b", "qwen3_tts_0_6b"] {
        let (status, headers, wav) = send(
            &fx.router,
            json_req(
                Method::POST,
                &preview_uri,
                json!({
                    "text": format!("Previewing with {engine}."),
                    "engine": engine,
                    "language": "en"
                }),
                Some(&alice_auth),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "preview failed for engine={engine}");
        assert_eq!(headers[header::CONTENT_TYPE].to_str().unwrap(), "audio/wav");
        assert_valid_nonzero_wav(&wav, 24_000);
    }

    // kokoro_82m does not support zero-shot voice cloning -> 400.
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            &preview_uri,
            json!({ "text": "Nope", "engine": "kokoro_82m" }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Unknown engine -> 400.
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            &preview_uri,
            json!({ "text": "Nope", "engine": "unknown-tts" }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Invalid JSON -> 400.
    let (status, _, _) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(&preview_uri)
            .header(header::AUTHORIZATION, &alice_auth)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{not-json"))
            .expect("bad json preview"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 5. POST /api/tts/speak
    // Valid speak using cloned voice.
    let (status, headers, speak_wav) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/tts/speak",
            json!({
                "text": "Far beyond the breakwater, a single bell tolled.",
                "voice_id": voice_id,
                "engine": "omnivoice",
                "language": "en"
            }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE].to_str().unwrap(), "audio/wav");
    assert_valid_nonzero_wav(&speak_wav, 24_000);

    // Valid speak without explicit voice_id (default / fallback reference).
    let (status, headers, fallback_wav) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/tts/speak",
            json!({ "text": "Speaking with fallback voice." }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE].to_str().unwrap(), "audio/wav");
    assert_valid_nonzero_wav(&fallback_wav, 24_000);

    // Empty / whitespace text rejected with 400.
    for empty_text in ["", "   \n\t  "] {
        let (status, _, _) = send(
            &fx.router,
            json_req(
                Method::POST,
                "/api/tts/speak",
                json!({ "text": empty_text }),
                Some(&alice_auth),
            ),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "expected 400 for empty text {empty_text:?}"
        );
    }

    // Invalid engine rejected with 400.
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            "/api/tts/speak",
            json!({ "text": "Hi", "engine": "not-an-engine" }),
            Some(&alice_auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 6. DELETE /api/ai/voices/{id}
    let delete_uri = format!("/api/ai/voices/{voice_id}");
    let voice_dir = fx.state_dir.join("user_voices").join(&voice_id);
    assert!(voice_dir.is_dir());

    // Bob cannot delete Alice's voice.
    let (status, _, _) = send(
        &fx.router,
        Request::builder()
            .method(Method::DELETE)
            .uri(&delete_uri)
            .header(header::AUTHORIZATION, &bob_auth)
            .body(Body::empty())
            .expect("bob delete req"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(voice_dir.is_dir());

    // Alice deletes her voice.
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::DELETE)
            .uri(&delete_uri)
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .expect("alice delete req"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let del_json: Value = serde_json::from_slice(&body).expect("delete json");
    assert_eq!(del_json["deleted"], true);
    assert_eq!(del_json["id"], voice_id);
    assert!(!voice_dir.exists(), "voice directory should be removed on delete");

    // Repeat delete returns 404.
    let (status, _, _) = send(
        &fx.router,
        Request::builder()
            .method(Method::DELETE)
            .uri(&delete_uri)
            .header(header::AUTHORIZATION, &alice_auth)
            .body(Body::empty())
            .expect("repeat delete req"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn voices_clone_rejects_invalid_inputs() {
    let fx = setup_fixture().await;
    let auth = register_user(&fx.router, "validator", "pw-validator", None, None).await;
    let valid_wav_b64 = BASE64_STD.encode(synthetic_wav_bytes(0.5, 24_000, 260.0));
    let empty_wav_b64 = BASE64_STD.encode(encode_wav_pcm16_mono(&[], 24_000));

    let invalid_payloads = [
        json!({
            "name": "   ",
            "samples": [{ "label": "s1", "audio_wav_base64": valid_wav_b64 }]
        }),
        json!({
            "name": "No Samples",
            "samples": []
        }),
        json!({
            "name": "Bad Base64",
            "samples": [{ "label": "s1", "audio_wav_base64": "%%%NOT_BASE64%%%" }]
        }),
        json!({
            "name": "Not A WAV",
            "samples": [{ "label": "s1", "audio_wav_base64": BASE64_STD.encode(b"plain text") }]
        }),
        json!({
            "name": "Empty Frames",
            "samples": [{ "label": "s1", "audio_wav_base64": empty_wav_b64 }]
        }),
    ];

    for payload in invalid_payloads {
        let (status, _, _) = send(
            &fx.router,
            json_req(Method::POST, "/api/ai/voices/clone", payload.clone(), Some(&auth)),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "expected 400 for payload: {payload}"
        );
    }

    // Malformed JSON body returns 400.
    let (status, _, _) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/ai/voices/clone")
            .header(header::AUTHORIZATION, &auth)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{broken"))
            .expect("bad json"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn studio_job_sse_audio_revision_select_take_undo_redo_flow() {
    let fx = setup_fixture().await;
    let auth = register_user(&fx.router, "studio_dir", "studio-pass", None, None).await;

    // Configure cast so revision can switch speaker to "Clara".
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::PUT,
            &format!("/api/books/{}/audiobook/cast", fx.book_id),
            json!({
                "cast": [{ "speaker": "Clara", "voice_id": "voice-clara-01", "style": "steady" }]
            }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Unknown job returns 404 across job sub-routes.
    let (status, _, _) = send(
        &fx.router,
        Request::builder()
            .uri(format!("/api/books/{}/audiobook/jobs/missing/chunks", fx.book_id))
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .expect("missing job"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Start Studio job.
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
    let start_json: Value = serde_json::from_slice(&body).expect("start json");
    let job_id = start_json["job_id"].as_str().expect("job_id").to_string();
    assert_eq!(start_json["book_id"], fx.book_id);

    // Re-posting the same job_id returns 200 idempotently.
    let (status, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            &jobs_uri,
            json!({ "job_id": job_id }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let resume_json: Value = serde_json::from_slice(&body).expect("resume json");
    assert_eq!(resume_json["job_id"], job_id);

    // Poll GET .../chunks until completed with all 3 chunks populated.
    let chunks_uri = format!("{jobs_uri}/{job_id}/chunks");
    let mut chunks_json = Value::Null;
    for _ in 0..80 {
        let (status, _, body) = send(
            &fx.router,
            Request::builder()
                .uri(&chunks_uri)
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .expect("chunks req"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        chunks_json = serde_json::from_slice(&body).expect("chunks json");
        if chunks_json["chunks"].as_array().unwrap().len() == 3
            && chunks_json["status"] == "completed"
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    assert_eq!(chunks_json["status"], "completed");
    let chunks = chunks_json["chunks"].as_array().expect("chunks array");
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks[0]["take_count"], 1);
    assert_eq!(chunks[0]["active_take_index"], 0);
    let first_chunk_id = chunks[0]["chunk_id"].as_str().unwrap().to_string();

    // GET .../chunks/{chunk_id}/audio -> 200 full WAV.
    let audio_uri = format!("{chunks_uri}/{first_chunk_id}/audio");
    let (status, headers, wav_t0) = send(
        &fx.router,
        Request::builder()
            .uri(&audio_uri)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .expect("audio req"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE].to_str().unwrap(), "audio/wav");
    assert_eq!(
        headers[header::CONTENT_LENGTH]
            .to_str()
            .unwrap()
            .parse::<usize>()
            .unwrap(),
        wav_t0.len()
    );
    assert_valid_nonzero_wav(&wav_t0, 24_000);

    // Validation errors on POST .../revisions.
    let rev_uri = format!("{jobs_uri}/{job_id}/revisions");
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            &rev_uri,
            json!({ "chunk_id": "nonexistent-chunk", "reroll": true }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            &rev_uri,
            json!({ "chunk_id": first_chunk_id, "speaker": "UnknownPerson", "reroll": true }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Submit valid revision on chunk 0.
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
                "text_override": "Morning fog rolled rapidly across the stones.",
                "reroll": true
            }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rev_json: Value = serde_json::from_slice(&body).expect("rev json");
    assert_eq!(rev_json["status"], "revising");

    // GET .../events SSE stream returns text/event-stream with synthesis, complete, and revision events.
    let sse_resp = fx
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{jobs_uri}/{job_id}/events"))
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .expect("sse req"),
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

    let mut stream = sse_resp.into_body().into_data_stream();
    let mut sse_text = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(std::time::Duration::from_millis(500), stream.next()).await {
            Ok(Some(Ok(bytes))) => {
                sse_text.push_str(&String::from_utf8_lossy(&bytes));
                if sse_text.contains("event: revision") {
                    break;
                }
            }
            _ => break,
        }
    }
    assert!(
        sse_text.contains("event: synthesis"),
        "missing synthesis event in SSE:\n{sse_text}"
    );
    assert!(
        sse_text.contains("event: complete"),
        "missing complete event in SSE:\n{sse_text}"
    );
    assert!(
        sse_text.contains("event: revision"),
        "missing revision event in SSE:\n{sse_text}"
    );
    assert!(sse_text.contains("Morning fog rolled rapidly across the stones."));

    // Confirm chunk now has 2 takes and take 1 differs from take 0.
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .uri(&chunks_uri)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .expect("updated chunks req"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let updated: Value = serde_json::from_slice(&body).expect("updated json");
    let c0 = &updated["chunks"][0];
    assert_eq!(c0["speaker"], "Clara");
    assert_eq!(c0["take_count"], 2);
    assert_eq!(c0["active_take_index"], 1);
    assert_eq!(c0["mood"], "anger");
    assert_eq!(c0["intensity"], 2);
    assert_eq!(c0["pace"], "slow");
    assert_eq!(c0["pause_ms"], 250);

    let (status, _, wav_t1) = send(
        &fx.router,
        Request::builder()
            .uri(format!("{audio_uri}?take=1"))
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .expect("take 1 req"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_nonzero_wav(&wav_t1, 24_000);
    assert_ne!(wav_t0, wav_t1);

    // Invalid take index on select-take returns 400.
    let select_uri = format!("{chunks_uri}/{first_chunk_id}/select-take");
    let (status, _, _) = send(
        &fx.router,
        json_req(
            Method::POST,
            &select_uri,
            json!({ "take_index": 99 }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Switch active take back to 0.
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
    let sel_json: Value = serde_json::from_slice(&body).expect("select json");
    assert_eq!(sel_json["chunk"]["active_take_index"], 0);
    assert!(sel_json["undo_depth"].as_u64().unwrap() >= 1);

    // Undo reverts active_take_index back to 1.
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("{jobs_uri}/{job_id}/undo"))
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .expect("undo req"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let undo_json: Value = serde_json::from_slice(&body).expect("undo json");
    assert_eq!(undo_json["ok"], true);
    assert_eq!(undo_json["chunks"][0]["active_take_index"], 1);
    assert_eq!(undo_json["redo_depth"], 1);

    // Redo re-applies active_take_index = 0.
    let (status, _, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("{jobs_uri}/{job_id}/redo"))
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .expect("redo req"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let redo_json: Value = serde_json::from_slice(&body).expect("redo json");
    assert_eq!(redo_json["ok"], true);
    assert_eq!(redo_json["chunks"][0]["active_take_index"], 0);
    assert_eq!(redo_json["redo_depth"], 0);
}

#[tokio::test]
async fn studio_chunk_audio_supports_http_range_206_partial_content() {
    let fx = setup_fixture().await;
    let auth = register_user(&fx.router, "range_user", "range-pass", None, None).await;

    let jobs_uri = format!("/api/books/{}/audiobook/jobs", fx.book_id);
    let (status, _, body) = send(
        &fx.router,
        json_req(
            Method::POST,
            &jobs_uri,
            json!({ "max_chunks": 1, "step_delay_ms": 2 }),
            Some(&auth),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let job_id = serde_json::from_slice::<Value>(&body).unwrap()["job_id"]
        .as_str()
        .unwrap()
        .to_string();

    let chunks_uri = format!("{jobs_uri}/{job_id}/chunks");
    let mut chunk_id = String::new();
    for _ in 0..80 {
        let (status, _, body) = send(
            &fx.router,
            Request::builder()
                .uri(&chunks_uri)
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .expect("chunks req"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let parsed: Value = serde_json::from_slice(&body).expect("chunks json");
        if parsed["status"] == "completed" {
            chunk_id = parsed["chunks"][0]["chunk_id"]
                .as_str()
                .unwrap()
                .to_string();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    assert!(!chunk_id.is_empty(), "studio job did not finish");

    let audio_uri = format!("{chunks_uri}/{chunk_id}/audio");
    let (full_status, _full_headers, full_wav) = send(
        &fx.router,
        Request::builder()
            .uri(&audio_uri)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .expect("full audio req"),
    )
    .await;
    assert_eq!(full_status, StatusCode::OK);
    assert_valid_nonzero_wav(&full_wav, 24_000);

    // Byte-range request for the 44-byte RIFF/WAVE header must return 206 Partial Content.
    let (range_status, range_headers, range_body) = send(
        &fx.router,
        Request::builder()
            .uri(&audio_uri)
            .header(header::AUTHORIZATION, &auth)
            .header(header::RANGE, "bytes=0-43")
            .body(Body::empty())
            .expect("range audio req"),
    )
    .await;
    assert_eq!(
        range_status,
        StatusCode::PARTIAL_CONTENT,
        "GET {audio_uri} with Range: bytes=0-43 must return 206 Partial Content"
    );
    assert_eq!(
        range_headers
            .get(header::ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    assert_eq!(
        range_headers
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok()),
        Some(format!("bytes 0-43/{}", full_wav.len()).as_str())
    );
    assert_eq!(range_body.len(), 44);
    assert_eq!(&range_body[0..4], b"RIFF");
    assert_eq!(&range_body[8..12], b"WAVE");
    assert_eq!(&range_body[..], &full_wav[..44]);
}
