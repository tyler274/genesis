#![deny(warnings)]

use std::fs;
#[cfg(unix)]
use std::path::Path;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use genesis_db::{Library, NewBook};
use genesis_formats::{
    Block, BlockKind, Chapter, Document, ReadAlongBundle, ReadAlongInterval, ReadAlongPassage,
    ReadAlongPassageKind, write_epub_file, write_readalong_json_file,
};
use genesis_server::{AppState, build_router};
use http_body_util::BodyExt;
use serde_json::Value;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

struct TestFixture {
    _dir: TempDir,
    router: Router,
    dune_id: i64,
    notes_id: i64,
    m4b_bytes: Vec<u8>,
}

fn make_m4b_bytes() -> Vec<u8> {
    // Deterministic 512-byte payload starting with an ISO BMFF ftyp header marker.
    let mut data = Vec::with_capacity(512);
    data.extend_from_slice(b"\x00\x00\x00\x18ftypM4B \x00\x00\x00\x00M4B mp42");
    for i in data.len()..512 {
        data.push(((i * 37 + 13) % 251) as u8);
    }
    data
}

async fn setup_fixture() -> TestFixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let lib_dir = dir.path().join("lib");
    let src_dir = dir.path().join("src");
    fs::create_dir_all(&src_dir).expect("src dir");

    let library = Library::create(&lib_dir).await.expect("create library");

    // Book 1: Dune & Friends (tests XML escaping, OPDS search, EPUB chapters, M4B streaming, read-along).
    let m4b_bytes = make_m4b_bytes();
    let m4b_path = src_dir.join("dune.m4b");
    fs::write(&m4b_path, &m4b_bytes).expect("write m4b");

    let epub_path = src_dir.join("dune.epub");
    let mut doc = Document::new(
        "Dune & Friends",
        "epub",
        vec![
            Chapter::from_blocks(
                "Chapter 1: Arrakis",
                vec![
                    Block::new("b1", BlockKind::Heading, "ch1.xhtml#0", "Chapter 1"),
                    Block::new(
                        "b2",
                        BlockKind::Paragraph,
                        "ch1.xhtml#1",
                        "A beginning is a very delicate time.",
                    ),
                ],
            ),
            Chapter::from_blocks(
                "Chapter 2: The Desert",
                vec![Block::new(
                    "b3",
                    BlockKind::Paragraph,
                    "ch2.xhtml#0",
                    "The spice must flow.",
                )],
            ),
        ],
    );
    doc.authors = vec!["Frank Herbert".into()];
    write_epub_file(&doc, &epub_path).expect("write epub");

    let dune = library
        .add_book(NewBook {
            title: "Dune & Friends".into(),
            authors: vec!["Frank Herbert".into()],
            tags: vec!["scifi".into(), "classic".into()],
            comments: Some("A tale of <sand> & \"spice\".".into()),
            publisher: Some("Chilton Books".into()),
            format_files: vec![m4b_path, epub_path],
            ..Default::default()
        })
        .await
        .expect("add dune");

    // Write a valid sidecar read-along JSON bundle inside Dune's book folder.
    let bundle = ReadAlongBundle::build(
        "faithful",
        "sha256:testdigest",
        vec![
            ReadAlongInterval {
                ms: 1200,
                passage: ReadAlongPassage {
                    keys: vec!["k1".into()],
                    chapter: "Chapter 1: Arrakis".into(),
                    text: "A beginning is a very delicate time.".into(),
                    kind: ReadAlongPassageKind::Source,
                    source_start: Some(0),
                    source_end: Some(36),
                    source_utf16_start: Some(0),
                    source_utf16_end: Some(36),
                },
            },
            ReadAlongInterval {
                ms: 800,
                passage: ReadAlongPassage {
                    keys: vec!["k2".into()],
                    chapter: "Chapter 2: The Desert".into(),
                    text: "The spice must flow.".into(),
                    kind: ReadAlongPassageKind::Source,
                    source_start: Some(0),
                    source_end: Some(20),
                    source_utf16_start: Some(0),
                    source_utf16_end: Some(20),
                },
            },
        ],
    )
    .expect("build read-along bundle");
    let dune_book_dir = library.root().join(&dune.path);
    write_readalong_json_file(&bundle, &dune_book_dir.join("faithful.readalong.json"))
        .expect("write read-along");

    // Book 2: Rust Notes (no formats, no read-along).
    let notes = library
        .add_book(NewBook {
            title: "Rust Systems Notes".into(),
            authors: vec!["Jane Doe".into()],
            tags: vec!["programming".into()],
            ..Default::default()
        })
        .await
        .expect("add notes");

    let state = AppState::new(library, "Test <Catalog> & Archive");
    let router = build_router(state);

    TestFixture {
        _dir: dir,
        router,
        dune_id: dune.id,
        notes_id: notes.id,
        m4b_bytes,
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

#[tokio::test]
async fn opds1_atom_feeds_are_valid_xml_and_escaped() {
    let fx = setup_fixture().await;

    // Root navigation feed
    let (status, headers, body) = send(
        &fx.router,
        Request::builder().uri("/opds").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ct = headers[header::CONTENT_TYPE].to_str().unwrap();
    assert!(ct.contains("application/atom+xml"), "unexpected content-type: {ct}");
    let xml = String::from_utf8(body).unwrap();
    let doc = roxmltree::Document::parse(&xml).expect("root feed must be valid XML");
    assert_eq!(doc.root_element().tag_name().name(), "feed");
    assert!(xml.contains("Test &lt;Catalog&gt; &amp; Archive"));
    assert!(xml.contains("href=\"/opds/all\""));

    // All-books acquisition feed
    let (status, _headers, body) = send(
        &fx.router,
        Request::builder()
            .uri("/opds/all")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let xml = String::from_utf8(body).unwrap();
    let doc = roxmltree::Document::parse(&xml).expect("all feed must be valid XML");
    let entries: Vec<_> = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "entry")
        .collect();
    assert_eq!(entries.len(), 2);

    let m4b_href = format!("/api/books/{}/format/m4b", fx.dune_id);
    let has_m4b_acq = doc.descendants().any(|n| {
        n.tag_name().name() == "link"
            && n.attribute("rel") == Some("http://opds-spec.org/acquisition")
            && n.attribute("href") == Some(m4b_href.as_str())
            && n.attribute("type") == Some("audio/mp4")
            && n.attribute("length") == Some("512")
    });
    assert!(has_m4b_acq, "missing M4B acquisition link in:\n{xml}");

    // Search forwarding to SeaORM Library::search
    let (status, _headers, body) = send(
        &fx.router,
        Request::builder()
            .uri("/opds/search?q=tag:scifi")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let xml = String::from_utf8(body).unwrap();
    let doc = roxmltree::Document::parse(&xml).expect("search feed must be valid XML");
    let entries: Vec<_> = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "entry")
        .collect();
    assert_eq!(entries.len(), 1);
    assert!(xml.contains("Dune &amp; Friends"));
    assert!(!xml.contains("Rust Systems Notes"));

    // Invalid search syntax returns 400
    let (status, _headers, _body) = send(
        &fx.router,
        Request::builder()
            .uri("/opds/search?q=title:%22unclosed")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn opds2_json_feeds_and_search_work() {
    let fx = setup_fixture().await;

    let (status, headers, body) = send(
        &fx.router,
        Request::builder()
            .uri("/opds/v2")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ct = headers[header::CONTENT_TYPE].to_str().unwrap();
    assert!(ct.contains("application/opds+json"), "unexpected content-type: {ct}");
    let root: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(root["metadata"]["numberOfItems"], 2);
    assert_eq!(root["navigation"][0]["href"], "/opds/v2/books");

    let (status, _headers, body) = send(
        &fx.router,
        Request::builder()
            .uri("/opds/v2/books")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let catalog: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(catalog["publications"].as_array().unwrap().len(), 2);

    let (status, _headers, body) = send(
        &fx.router,
        Request::builder()
            .uri("/opds/v2/books?q=title:Rust")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let filtered: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(filtered["metadata"]["numberOfItems"], 1);
    assert_eq!(
        filtered["publications"][0]["metadata"]["title"],
        "Rust Systems Notes"
    );
}

#[tokio::test]
async fn catalog_chapters_and_readalong_api_work() {
    let fx = setup_fixture().await;

    let (status, _headers, body) = send(
        &fx.router,
        Request::builder()
            .uri("/api/books")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let list: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(list["total"], 2);

    let (status, _headers, body) = send(
        &fx.router,
        Request::builder()
            .uri(format!("/api/books/{}", fx.dune_id))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let book: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(book["title"], "Dune & Friends");

    let (status, _headers, body) = send(
        &fx.router,
        Request::builder()
            .uri(format!("/api/books/{}/chapters", fx.dune_id))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ch: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(ch["format"], "epub");
    assert_eq!(ch["chapters"].as_array().unwrap().len(), 2);

    let (status, _headers, body) = send(
        &fx.router,
        Request::builder()
            .uri(format!("/api/books/{}/readalong?edition=faithful", fx.dune_id))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ra: ReadAlongBundle = serde_json::from_slice(&body).unwrap();
    assert_eq!(ra.edition, "faithful");
    assert_eq!(ra.intervals.len(), 2);

    // Missing read-along / chapters on book 2 -> 404
    let (status, _, _) = send(
        &fx.router,
        Request::builder()
            .uri(format!("/api/books/{}/readalong", fx.notes_id))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _, _) = send(
        &fx.router,
        Request::builder()
            .uri(format!("/api/books/{}/chapters", fx.notes_id))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn m4b_range_streaming_supports_200_206_head_and_416() {
    let fx = setup_fixture().await;
    let uri = format!("/api/books/{}/format/m4b", fx.dune_id);
    let total = fx.m4b_bytes.len();

    // Full download (200)
    let (status, headers, body) = send(
        &fx.router,
        Request::builder().uri(&uri).body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(headers[header::CONTENT_TYPE], "audio/mp4");
    assert_eq!(headers[header::CONTENT_LENGTH], total.to_string());
    assert_eq!(body, fx.m4b_bytes);

    // HEAD returns empty body with headers
    let (status, headers, body) = send(
        &fx.router,
        Request::builder()
            .method(Method::HEAD)
            .uri(&uri)
            .header(header::RANGE, "bytes=10-25")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers[header::CONTENT_RANGE], format!("bytes 10-25/{total}"));
    assert_eq!(headers[header::CONTENT_LENGTH], "16");
    assert!(body.is_empty());

    // Explicit slice
    let (status, headers, body) = send(
        &fx.router,
        Request::builder()
            .uri(&uri)
            .header(header::RANGE, "bytes=10-25")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(headers[header::CONTENT_RANGE], format!("bytes 10-25/{total}"));
    assert_eq!(headers[header::CONTENT_LENGTH], "16");
    assert_eq!(body, fx.m4b_bytes[10..=25]);

    // Open-ended range
    let (status, headers, body) = send(
        &fx.router,
        Request::builder()
            .uri(&uri)
            .header(header::RANGE, "bytes=490-")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        headers[header::CONTENT_RANGE],
        format!("bytes 490-{}/{total}", total - 1)
    );
    assert_eq!(headers[header::CONTENT_LENGTH], (total - 490).to_string());
    assert_eq!(body, fx.m4b_bytes[490..]);

    // Suffix range
    let (status, headers, body) = send(
        &fx.router,
        Request::builder()
            .uri(&uri)
            .header(header::RANGE, "bytes=-16")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        headers[header::CONTENT_RANGE],
        format!("bytes {}-{}/{total}", total - 16, total - 1)
    );
    assert_eq!(headers[header::CONTENT_LENGTH], "16");
    assert_eq!(body, fx.m4b_bytes[total - 16..]);

    // End beyond EOF clamps to EOF
    let (status, headers, body) = send(
        &fx.router,
        Request::builder()
            .uri(&uri)
            .header(header::RANGE, "bytes=500-9999")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        headers[header::CONTENT_RANGE],
        format!("bytes 500-{}/{total}", total - 1)
    );
    assert_eq!(body, fx.m4b_bytes[500..]);

    // Invalid / unsatisfiable ranges -> 416
    for bad in [
        "bytes=999-1000",
        "bytes=512-",
        "bytes=20-10",
        "bytes=-0",
        "bytes=abc",
        "bytes=0-1,2-3",
    ] {
        let (status, headers, body) = send(
            &fx.router,
            Request::builder()
                .uri(&uri)
                .header(header::RANGE, bad)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE, "expected 416 for {bad}");
        assert_eq!(headers[header::CONTENT_RANGE], format!("bytes */{total}"));
        assert!(body.is_empty());
    }
}

#[tokio::test]
async fn rejects_traversal_missing_format_and_escape_symlinks() {
    let fx = setup_fixture().await;

    for bad_uri in [
        format!("/api/books/{}/format/..%2Fmetadata.db", fx.dune_id),
        format!("/api/books/{}/format/..%2F..%2Fetc%2Fpasswd", fx.dune_id),
        format!("/api/books/{}/format/sub/file", fx.dune_id),
        format!("/api/books/{}/format/foo.bar", fx.dune_id),
    ] {
        let (status, _, _) = send(
            &fx.router,
            Request::builder()
                .uri(&bad_uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "expected 400 for {bad_uri}");
    }

    // Missing format -> 404
    let (status, _, _) = send(
        &fx.router,
        Request::builder()
            .uri(format!("/api/books/{}/format/pdf", fx.dune_id))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Missing book -> 404
    let (status, _, _) = send(
        &fx.router,
        Request::builder()
            .uri("/api/books/9999/format/m4b")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Unit-check resolve_safe_asset_path against symlink escaping library root
    #[cfg(unix)]
    {
        let temp = tempfile::tempdir().unwrap();
        let lib_root = temp.path().join("lib");
        let book_dir = lib_root.join("Author").join("Book (1)");
        fs::create_dir_all(&book_dir).unwrap();
        let outside = temp.path().join("secret.txt");
        fs::write(&outside, b"top secret").unwrap();
        let link = book_dir.join("escape.m4b");
        std::os::unix::fs::symlink(&outside, &link).unwrap();

        let err = genesis_server::mime::resolve_safe_asset_path(
            &lib_root,
            Path::new("Author").join("Book (1)").to_str().unwrap(),
            &link,
        )
        .expect_err("escape symlink must be rejected");
        assert!(matches!(
            err,
            genesis_server::mime::PathValidationError::BadRequest(_)
        ));
    }
}

#[tokio::test]
async fn serves_over_ephemeral_loopback_listener() {
    let fx = setup_fixture().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = fx.router.clone();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET /api/books/{}/format/m4b HTTP/1.1\r\nHost: {addr}\r\nRange: bytes=4-7\r\nConnection: close\r\n\r\n",
        fx.dune_id
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await.unwrap();

    server.abort();

    let header_end = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("http header separator");
    let head = std::str::from_utf8(&resp[..header_end]).unwrap();
    let body = &resp[header_end + 4..];

    assert!(head.starts_with("HTTP/1.1 206 Partial Content"), "head: {head}");
    assert!(head.contains("content-range: bytes 4-7/512"), "head: {head}");
    assert_eq!(body, b"ftyp");
}
