#![deny(warnings)]
//! Integration tests for `/api/i18n/*` and `/api/books/{id}/translate` (default `gemini-4-neon`).

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use genesis_db::{Library, NewBook};
use genesis_i18n::{
    DEFAULT_GEMINI_MODEL, RECOMMENDED_GEMINI_TRANSLATION_MODELS, TextDirection, TranslationBackend,
    TranslationError, TranslationRequest, TranslationResponse,
};
use genesis_server::auth_db::AuthDb;
use genesis_server::{AppState, build_router};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt as _;

struct MockTranslator;

#[async_trait::async_trait]
impl TranslationBackend for MockTranslator {
    async fn translate(
        &self,
        req: &TranslationRequest,
    ) -> Result<TranslationResponse, TranslationError> {
        let is_ja = req.target_lang.starts_with("ja");
        let is_he = req.target_lang.starts_with("he");
        Ok(TranslationResponse {
            translated_text: if is_ja {
                "彼女は静かに本を開いた。".to_string()
            } else if is_he {
                "בְּרֵאשִׁ֖ית בָּרָ֣א".to_string()
            } else {
                format!("[{}] {}", req.target_lang, req.text)
            },
            ruby_html: if is_ja && req.include_furigana {
                Some("<ruby>彼女<rt>かのじょ</rt></ruby>は静かに本を開いた。".to_string())
            } else {
                None
            },
            tts_phonetic_text: if is_ja {
                "かのじょはしずかにほんをひらいた。".to_string()
            } else {
                req.text.clone()
            },
            detected_source_lang: req.source_lang.clone().unwrap_or_else(|| "en".to_string()),
            target_lang: req.target_lang.clone(),
            direction: if is_he {
                TextDirection::Rtl
            } else {
                TextDirection::Ltr
            },
            linguistic_notes: vec!["mocked".to_string()],
            provider_used: "mock-gemini".to_string(),
            model_used: DEFAULT_GEMINI_MODEL.to_string(),
        })
    }
}

async fn send(router: &Router, req: Request<Body>) -> (StatusCode, Vec<u8>) {
    let resp = router.clone().oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, bytes.to_vec())
}

#[tokio::test]
async fn i18n_languages_bundle_script_and_translate_with_gemini_4_neon() {
    let dir = TempDir::new().unwrap();
    let lib = Library::create(&dir.path().join("lib")).await.unwrap();
    let mut nb = NewBook::new("Global Reader");
    nb.authors = vec!["Author".to_string()];
    let book = lib.add_book(nb).await.unwrap();
    let auth_db = Arc::new(
        AuthDb::open(&dir.path().join("state").join("auth.db"))
            .await
            .unwrap(),
    );
    let state = AppState::new(lib, "Global")
        .with_state_dir(Some(dir.path().join("state")))
        .with_auth_db(auth_db)
        .with_auth_required(true)
        .with_translator(Arc::new(MockTranslator));
    let router = build_router(state);

    // Register & get token
    let (status, body) = send(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/auth/register")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "username": "bob", "password": "pw-12345678" }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let token = serde_json::from_slice::<Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let auth = format!("Bearer {token}");

    // 1. Languages endpoint reports >= 150 langs, >= 99% coverage, gemini-4-neon default
    let (status, body) = send(
        &router,
        Request::builder()
            .uri("/api/i18n/languages")
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let langs: Value = serde_json::from_slice(&body).unwrap();
    assert!(langs["total"].as_u64().unwrap() >= 150);
    assert!(langs["population_coverage_pct"].as_f64().unwrap() >= 99.0);
    assert_eq!(langs["default_model"], "gemini-4-neon");
    assert_eq!(
        langs["recommended_models"],
        json!(RECOMMENDED_GEMINI_TRANSLATION_MODELS)
    );

    // 2. Locale bundle endpoint returns RTL for Hebrew
    let (status, body) = send(
        &router,
        Request::builder()
            .uri("/api/i18n/bundle/he")
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let bundle: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(bundle["lang"], "he");
    assert_eq!(bundle["direction"], "rtl");
    assert!(!bundle["strings"].as_object().unwrap().is_empty());

    // 3. Analyze script detects Hebrew cantillation & niqqud
    let (status, body) = send(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/i18n/analyze-script")
            .header(header::AUTHORIZATION, &auth)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "text": "בְּרֵאשִׁ֖ית בָּרָ֣א אֱלֹהִ֑ים" }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let analysis: Value = serde_json::from_slice(&body).unwrap();
    assert!(analysis["vocalization_mark_count"].as_u64().unwrap() > 0);
    assert!(analysis["cantillation_mark_count"].as_u64().unwrap() > 0);
    assert_eq!(analysis["recommended_direction"], "rtl");

    // 4. Translate passage into Japanese with furigana
    let (status, body) = send(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/books/{}/translate", book.id))
            .header(header::AUTHORIZATION, &auth)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "text": "She quietly opened the book.",
                    "target_lang": "ja",
                    "include_furigana": true
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let tr: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(tr["model_used"], "gemini-4-neon");
    assert!(tr["ruby_html"].as_str().unwrap().contains("<ruby>"));
}
