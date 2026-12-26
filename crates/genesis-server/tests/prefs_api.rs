#![deny(warnings)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use genesis_db::{Library, MASKED_SECRET, NewBook};
use genesis_server::auth_db::AuthDb;
use genesis_server::{AppState, build_router};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

async fn json_request(
    app: &axum::Router,
    method: Method,
    uri: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    let req = if let Some(val) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(val.to_string()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

#[tokio::test]
async fn preferences_crud_secret_masking_and_reset() {
    let tmp = TempDir::new().unwrap();
    let lib = Library::create(tmp.path().join("lib")).await.unwrap();
    let state = AppState::new(lib, "Prefs Test Library");
    let app = build_router(state);

    // 1. GET defaults
    let (st, defaults) = json_request(&app, Method::GET, "/api/preferences", None, None).await;
    assert_eq!(st, StatusCode::OK, "resp: {defaults}");
    assert_eq!(defaults["adding"]["automerge_policy"], "ignore");
    assert_eq!(
        defaults["saving"]["save_template"],
        "{author_sort}/{title}/{title} - {authors}"
    );
    assert_eq!(defaults["conversion"]["page_setup_profile"], "default");
    assert_eq!(defaults["metadata_sources"][0]["id"], "ollama_qwen4");

    // 2. PUT partial patch including email password
    let (st, updated) = json_request(
        &app,
        Method::PUT,
        "/api/preferences",
        None,
        Some(json!({
            "adding": { "automerge_policy": "new_record", "auto_add_tags": ["Unread"] },
            "saving": { "ascii_filenames": true },
            "sending": { "metadata_management": "automatic" },
            "conversion": { "page_setup_profile": "kindle", "smarten_punctuation": true },
            "plugboards": [{
                "format": "EPUB",
                "device": "KINDLE",
                "source_template": "{series} {series_index:0>2s} - {title}",
                "destination_field": "title"
            }],
            "coloring_rules": [{
                "id": "fav-green",
                "column": "title",
                "condition_field": "tags",
                "operator": "contains",
                "value": "Unread",
                "color_hex": "#22c55e",
                "icon_name": "bookmark"
            }],
            "keyboard_shortcuts": { "preferences": "Ctrl+," },
            "stored_templates": { "short_badge": "[{series} #{series_index:0>2s}]" },
            "email_delivery": {
                "default_profile": "home",
                "profiles": [{
                    "id": "home",
                    "name": "Home SMTP",
                    "smtp_host": "smtp.example.org",
                    "smtp_port": 587,
                    "use_tls": true,
                    "username": "reader@example.org",
                    "password_env": "HOME_SMTP_PASS",
                    "password": "my-real-smtp-password",
                    "from_address": "reader@example.org",
                    "recipients": ["device@kindle.com"]
                }]
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp: {updated}");
    assert_eq!(updated["adding"]["automerge_policy"], "new_record");
    assert_eq!(updated["saving"]["ascii_filenames"], true);
    assert_eq!(
        updated["saving"]["save_template"],
        "{author_sort}/{title}/{title} - {authors}"
    );
    assert_eq!(updated["email_delivery"]["profiles"][0]["password"], MASKED_SECRET);
    assert_eq!(updated["email_delivery"]["profiles"][0]["has_password"], true);
    assert!(
        !updated.to_string().contains("my-real-smtp-password"),
        "secret must never be echoed"
    );

    // 3. GET must mask password and preserve all updates
    let (st, fetched) = json_request(&app, Method::GET, "/api/preferences", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(fetched["email_delivery"]["profiles"][0]["password"], MASKED_SECRET);
    assert_eq!(
        fetched["email_delivery"]["profiles"][0]["password_env"],
        "HOME_SMTP_PASS"
    );
    assert!(
        !fetched.to_string().contains("my-real-smtp-password"),
        "GET must never leak SMTP password"
    );

    // 4. POST reset restores defaults
    let (st, reset) =
        json_request(&app, Method::POST, "/api/preferences/reset", None, None).await;
    assert_eq!(st, StatusCode::OK, "resp: {reset}");
    assert_eq!(reset["adding"]["automerge_policy"], "ignore");
    assert_eq!(reset["saving"]["ascii_filenames"], false);
    assert_eq!(reset["email_delivery"]["profiles"], json!([]));
    assert_eq!(reset["plugboards"], json!([]));
}

#[tokio::test]
async fn custom_columns_lifecycle_plugboard_preview_and_template_evaluate() {
    let tmp = TempDir::new().unwrap();
    let lib = Library::create(tmp.path().join("lib")).await.unwrap();
    let mut book = NewBook::new("Dune");
    book.authors = vec!["Frank Herbert".to_string()];
    book.series = Some("Dune Chronicles".to_string());
    book.series_index = Some(1.0);
    book.tags = vec!["Sci-Fi".to_string()];
    let added = lib.add_book(book).await.unwrap();

    let state = AppState::new(lib, "Cols & Templates");
    let app = build_router(state);

    // 1. Custom columns CRUD lifecycle
    let (st, created) = json_request(
        &app,
        Method::POST,
        "/api/custom-columns",
        None,
        Some(json!({
            "label": "shelf",
            "name": "Shelf Location",
            "datatype": "text",
            "is_multiple": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "resp: {created}");
    assert_eq!(created["label"], "shelf");

    let (st, list) = json_request(&app, Method::GET, "/api/custom-columns", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["columns"].as_array().unwrap().len(), 1);

    let (st, del) =
        json_request(&app, Method::DELETE, "/api/custom-columns/shelf", None, None).await;
    assert_eq!(st, StatusCode::OK, "resp: {del}");
    assert_eq!(del["deleted"], true);

    let (st, _) =
        json_request(&app, Method::DELETE, "/api/custom-columns/shelf", None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 2. Persist plugboard + stored template, then preview & evaluate
    let (st, _) = json_request(
        &app,
        Method::PUT,
        "/api/preferences",
        None,
        Some(json!({
            "plugboards": [{
                "format": "EPUB",
                "device": "KOBO",
                "source_template": "{series} {series_index:0>2s} - {title}",
                "destination_field": "title"
            }],
            "stored_templates": {
                "tag_badge": "[{series} #{series_index:0>2s}]"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, preview) = json_request(
        &app,
        Method::POST,
        "/api/plugboards/preview",
        None,
        Some(json!({
            "book_id": added.id,
            "format": "epub",
            "device": "kobo"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp: {preview}");
    assert_eq!(preview["applied_rules"], 1);
    assert_eq!(preview["original"]["title"], "Dune");
    assert_eq!(preview["transformed"]["title"], "Dune Chronicles 01 - Dune");

    // 3. Evaluate template using persisted stored template + request override
    let (st, eval_resp) = json_request(
        &app,
        Method::POST,
        "/api/templates/evaluate",
        None,
        Some(json!({
            "book_id": added.id,
            "template": "{@tag_badge} {@extra} :: {title}",
            "stored_templates": { "extra": "({tags})" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp: {eval_resp}");
    assert_eq!(
        eval_resp["result"],
        "[Dune Chronicles #01] (Sci-Fi) :: Dune"
    );
}

#[tokio::test]
async fn prefs_mutations_enforce_admin_role_when_auth_enabled() {
    let tmp = TempDir::new().unwrap();
    let lib = Library::create(tmp.path().join("lib")).await.unwrap();
    let auth_db = Arc::new(AuthDb::open(&tmp.path().join("auth.db")).await.unwrap());
    let state = AppState::new(lib, "Auth Prefs")
        .with_auth_db(auth_db)
        .with_auth_required(true);
    let app = build_router(state);

    // Unauthenticated GET & PUT -> 401
    let (st, _) = json_request(&app, Method::GET, "/api/preferences", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = json_request(
        &app,
        Method::PUT,
        "/api/preferences",
        None,
        Some(json!({ "saving": { "ascii_filenames": true } })),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Register first user (admin) and second user (member)
    let (st, admin_reg) = json_request(
        &app,
        Method::POST,
        "/api/auth/register",
        None,
        Some(json!({ "username": "admin", "password": "pw1-test-1234" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let admin_tok = admin_reg["token"].as_str().unwrap().to_string();

    let (st, member_reg) = json_request(
        &app,
        Method::POST,
        "/api/auth/register",
        Some(&admin_tok),
        Some(json!({ "username": "reader", "password": "pw2-test-1234", "role": "member" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let member_tok = member_reg["token"].as_str().unwrap().to_string();

    // Member can read prefs & custom columns, cannot mutate
    let (st, _) = json_request(&app, Method::GET, "/api/preferences", Some(&member_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) =
        json_request(&app, Method::GET, "/api/custom-columns", Some(&member_tok), None).await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = json_request(
        &app,
        Method::PUT,
        "/api/preferences",
        Some(&member_tok),
        Some(json!({ "saving": { "ascii_filenames": true } })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_request(
        &app,
        Method::POST,
        "/api/preferences/reset",
        Some(&member_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_request(
        &app,
        Method::POST,
        "/api/custom-columns",
        Some(&member_tok),
        Some(json!({ "label": "nope", "name": "Nope", "datatype": "text" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_request(
        &app,
        Method::DELETE,
        "/api/custom-columns/nope",
        Some(&member_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Admin can mutate all of them
    let (st, _) = json_request(
        &app,
        Method::PUT,
        "/api/preferences",
        Some(&admin_tok),
        Some(json!({ "saving": { "ascii_filenames": true } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_request(
        &app,
        Method::POST,
        "/api/preferences/reset",
        Some(&admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_request(
        &app,
        Method::POST,
        "/api/custom-columns",
        Some(&admin_tok),
        Some(json!({ "label": "okcol", "name": "OK", "datatype": "text" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = json_request(
        &app,
        Method::DELETE,
        "/api/custom-columns/okcol",
        Some(&admin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}
