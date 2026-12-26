#![deny(warnings)]
//! Cross-OS End-to-End Integration Testing Suite (M13.4 / DAB-1041).
//!
//! 100% hermetic: uses only disposable `TempDir` directories, ephemeral loopback
//! TCP port `0`, and `CARGO_MANIFEST_DIR`-relative paths so it executes
//! identically on Linux, Windows, and macOS with zero hardcoded Unix paths.
//! Zero `rusqlite` dependencies anywhere in the dependency tree.

use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use calibre_db::{
    BulkMetadataPatch, BulkTextField, CustomColumnValue, DuplicateKind, Library, NewBook,
    bulk_edit_metadata, bulk_regex_replace, find_duplicates, format_save_template, library_uuid,
};
use calibre_devices::{
    ClippingKind, KindleClipping, MigrationOptions, PortableAnnotation, execute_migration,
    export_openaudible_library, export_portable_archive, export_to_kindle, import_from_kindle,
    import_openaudible_library, import_portable_archive, load_imported_clippings,
    load_portable_annotations,
};
use calibre_formats::{
    Block, BlockKind, BookFormat, Chapter, Document, EpubMetadataUpdate, ReadAlongBundle,
    ReadAlongInterval, ReadAlongPassage, ReadAlongPassageKind, extract_cover_bytes,
    issue_to_epub_bytes, parse_bytes, parse_feed_xml, polish_epub_bytes, write_epub_file,
    write_readalong_json_file,
};
use calibre_reader::{AnchorStore, Edition, MARK_SCHEMA_VERSION, ReadingMark};
use calibre_server::auth_db::AuthDb;
use calibre_server::research_api::ResearchState;
use calibre_server::{AppState, build_router};
use calibre_i18n::{
    DEFAULT_GEMINI_MODEL, TextDirection, TranslationBackend, TranslationError, TranslationRequest,
    TranslationResponse,
};
use calibre_studio::voice_cloning::encode_wav_pcm16_mono;
use calibre_studio::{
    BookMetadataSnapshot, BookResearchBackend, BookResearchResult, CoverArtBrief,
    DEFAULT_DESIGN_VOICE_ID, ExternalBookFacts, QWEN4_UNCENSORED_OLLAMA_TAG, StudioError,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use voicebox_core::async_trait;

struct E2eMockTranslator;

#[async_trait]
impl TranslationBackend for E2eMockTranslator {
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
            linguistic_notes: vec!["e2e-mock".to_string()],
            provider_used: "mock-gemini".to_string(),
            model_used: DEFAULT_GEMINI_MODEL.to_string(),
        })
    }
}

struct E2eMockResearcher;

#[async_trait]
impl BookResearchBackend for E2eMockResearcher {
    async fn research(
        &self,
        _snapshot: &BookMetadataSnapshot,
        _external_facts: Option<&ExternalBookFacts>,
    ) -> Result<BookResearchResult, StudioError> {
        Ok(BookResearchResult {
            title: None,
            authors: Vec::new(),
            series: Some("Signal Quartet".into()),
            series_index: Some(1.0),
            pub_year: Some(2025),
            publisher: Some("Northlight Press".into()),
            isbn_candidates: vec!["9780143127796".into()],
            language: Some("eng".into()),
            synopsis: Some(
                "A spoiler-free maritime tale where a coastal keeper decodes an anomalous radio beam across the storm."
                    .into(),
            ),
            tags: vec!["maritime".into(), "lighthouse".into(), "mystery".into()],
            genres: vec!["Speculative Mystery".into()],
            themes: vec!["isolation".into(), "signal".into()],
            key_characters: Vec::new(),
            literary_context: Some("Modern coastal speculative fiction.".into()),
            related_books: Vec::new(),
            cover_art_brief: CoverArtBrief {
                visual_prompt: "Storm-lit lighthouse over midnight waves".into(),
                negative_prompt: "watermark, text".into(),
                art_style: "classic editorial".into(),
                palette_hex: vec!["#10253A".into(), "#2D5A7B".into(), "#D4A14A".into()],
                composition: "centered vertical symmetry".into(),
                focal_motif: "lighthouse lantern".into(),
                typography_style: "serif".into(),
            },
            confidence: BTreeMap::from([("synopsis".into(), 0.96)]),
            provenance: BTreeMap::new(),
            model_used: QWEN4_UNCENSORED_OLLAMA_TAG.into(),
        })
    }
}

fn bin_path(name: &str) -> PathBuf {
    let key = format!("CARGO_BIN_EXE_{name}");
    PathBuf::from(std::env::var(&key).unwrap_or_else(|_| panic!("missing env {key}")))
}

fn run_ok(cmd: &mut Command) -> String {
    let out = cmd.output().expect("failed to execute binary");
    assert!(
        out.status.success(),
        "command {:?} failed ({}):\nstdout: {}\nstderr: {}",
        cmd,
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    String::from_utf8(out.stdout).expect("stdout must be UTF-8")
}

fn web_dist_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("calibre-web")
        .join("dist")
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn basic_auth(user: &str, pass: &str) -> String {
    format!("Basic {}", base64_encode(format!("{user}:{pass}").as_bytes()))
}

struct HttpResponse {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "invalid JSON response (status {}): {e}\nbody: {}",
                self.status,
                String::from_utf8_lossy(&self.body)
            )
        })
    }
}

fn decode_chunked(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = std::str::from_utf8(&data[..pos]).unwrap_or("0");
        let size_hex = size_line.split(';').next().unwrap_or("0").trim();
        let size = usize::from_str_radix(size_hex, 16).unwrap_or(0);
        data = &data[pos + 2..];
        if size == 0 || data.len() < size {
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    out
}

async fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> HttpResponse {
    let mut stream = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("connect {addr} failed: {e}"));

    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    let mut has_content_length = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("content-length") {
            has_content_length = true;
        }
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() && !has_content_length {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");

    stream.write_all(req.as_bytes()).await.expect("write headers");
    if !body.is_empty() {
        stream.write_all(body).await.expect("write body");
    }
    stream.flush().await.expect("flush request");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read response");

    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("malformed HTTP response: {:?}", String::from_utf8_lossy(&raw)));
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status code");

    let mut hdrs = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let body_raw = &raw[split + 4..];
    let resp_body = if method.eq_ignore_ascii_case("HEAD") {
        Vec::new()
    } else if hdrs
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        decode_chunked(body_raw)
    } else if let Some(len) = hdrs
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        body_raw[..body_raw.len().min(len)].to_vec()
    } else {
        body_raw.to_vec()
    };

    HttpResponse {
        status,
        headers: hdrs,
        body: resp_body,
    }
}

async fn http_json(
    addr: SocketAddr,
    method: &str,
    path: &str,
    auth: Option<&str>,
    payload: &Value,
) -> HttpResponse {
    let bytes = serde_json::to_vec(payload).expect("serialize JSON payload");
    let mut hdrs = vec![("Content-Type", "application/json")];
    if let Some(a) = auth {
        hdrs.push(("Authorization", a));
    }
    http_request(addr, method, path, &hdrs, &bytes).await
}

async fn http_read_sse_until(
    addr: SocketAddr,
    path: &str,
    auth: &str,
    markers: &[&str],
    timeout: Duration,
) -> String {
    let mut stream = TcpStream::connect(addr).await.expect("connect SSE");
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth}\r\nAccept: text/event-stream\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await.expect("write SSE req");
    stream.flush().await.expect("flush SSE req");

    let mut collected = String::new();
    let mut buf = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(250), stream.read(&mut buf)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                collected.push_str(&String::from_utf8_lossy(&buf[..n]));
                if markers.iter().all(|m| collected.contains(m)) {
                    break;
                }
            }
            Ok(Err(e)) => panic!("SSE read error: {e}"),
            Err(_) => {
                if markers.iter().all(|m| collected.contains(m)) {
                    break;
                }
            }
        }
    }
    collected
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .expect("read_dir")
            .map(|e| e.expect("dir entry"))
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let rel = path
                .strip_prefix(base)
                .expect("strip prefix")
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                out.insert(rel, fs::read(&path).expect("read file for snapshot"));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn make_m4b_bytes() -> Vec<u8> {
    let mut data = Vec::with_capacity(1024);
    data.extend_from_slice(b"\x00\x00\x00\x18ftypM4B \x00\x00\x00\x00M4B mp42");
    for i in data.len()..1024 {
        data.push(((i * 37 + 13) % 251) as u8);
    }
    data
}

#[tokio::test]
async fn full_end_to_end_calibre_and_audiobook_journey() {
    let tmp = TempDir::new().expect("tempdir");
    let lib_dir = tmp.path().join("library");
    let state_dir = tmp.path().join("state");
    let src_dir = tmp.path().join("src");
    let migrate_dir = tmp.path().join("migrated");
    fs::create_dir_all(&state_dir).expect("state dir");
    fs::create_dir_all(&src_dir).expect("src dir");

    let calibredb = bin_path("calibredb-rs");
    let convert = bin_path("ebook-convert-rs");
    let audiobook = bin_path("audiobook-rs");

    // -------------------------------------------------------------------------
    // Stage 1: calibredb-rs add + custom columns + search + metadata
    // -------------------------------------------------------------------------
    let epub_path = src_dir.join("lighthouse.epub");
    let mut doc = Document::new(
        "The Lighthouse Signal",
        "epub",
        vec![
            Chapter::from_blocks(
                "Chapter 1: The Lantern",
                vec![
                    Block::new("b1", BlockKind::Heading, "ch1.xhtml#0", "Chapter 1"),
                    Block::new(
                        "b2",
                        BlockKind::Paragraph,
                        "ch1.xhtml#1",
                        "\"Keep the beam steady,\" warned Captain Mara as the fog rolled in.",
                    ),
                    Block::new(
                        "b3",
                        BlockKind::Paragraph,
                        "ch1.xhtml#2",
                        "Thomas adjusted the brass lens and checked the harbor log.",
                    ),
                ],
            ),
            Chapter::from_blocks(
                "Chapter 2: The Storm",
                vec![
                    Block::new("b4", BlockKind::Heading, "ch2.xhtml#0", "Chapter 2"),
                    Block::new(
                        "b5",
                        BlockKind::Paragraph,
                        "ch2.xhtml#1",
                        "Secret revelation: Elena carried the missing cipher inside her compass.",
                    ),
                ],
            ),
        ],
    );
    doc.authors = vec!["Clara Vance".into()];
    write_epub_file(&doc, &epub_path).expect("write epub");

    let m4b_bytes = make_m4b_bytes();
    let m4b_path = src_dir.join("lighthouse.m4b");
    fs::write(&m4b_path, &m4b_bytes).expect("write m4b");

    let add_out = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib_dir.to_str().unwrap()])
            .args([
                "add",
                "--title",
                "The Lighthouse Signal - Draft",
                "--authors",
                "Clara Vance",
                "--tags",
                "mystery,maritime,draft",
                "--series",
                "Harbor Tales",
                "--series-index",
                "1",
                "--isbn",
                "9780000001041",
            ])
            .arg(&epub_path)
            .arg(&m4b_path),
    );
    assert!(add_out.contains("Added book ids: 1"), "unexpected add out: {add_out}");

    // Add a custom column, virtual library, bulk edit + regex replace, duplicate detection, and save template.
    let lib = Library::open(&lib_dir).await.expect("open library");
    let cover_bytes: Vec<u8> = vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xD9,
    ];
    lib.set_cover_bytes(1, &cover_bytes).await.expect("set cover");

    let col = lib
        .create_custom_column("narrator", "Narrator", "text", false, None)
        .await
        .expect("create custom column");
    assert_eq!(col.label, "narrator");
    lib.set_custom_value(1, "narrator", CustomColumnValue::Text("Julian Grey".into()))
        .await
        .expect("set custom value");
    let vals = lib.get_custom_values("narrator").await.expect("get custom values");
    assert_eq!(vals.get(&1), Some(&CustomColumnValue::Text("Julian Grey".into())));

    lib.set_virtual_library("maritime_shelf", "tag:maritime")
        .await
        .expect("set virtual library");
    assert_eq!(
        lib.list_virtual_libraries()
            .await
            .expect("list virtual libraries")
            .get("maritime_shelf")
            .map(String::as_str),
        Some("tag:maritime")
    );

    let patched = bulk_edit_metadata(
        &lib,
        &[1],
        &BulkMetadataPatch {
            add_tags: vec!["verified".into()],
            remove_tags: vec!["draft".into()],
            publisher: Some(Some("Harbor Press".into())),
            ..Default::default()
        },
    )
    .await
    .expect("bulk edit metadata");
    assert_eq!(patched[0].publisher.as_deref(), Some("Harbor Press"));
    assert!(patched[0].tags.iter().any(|t| t == "verified"));
    assert!(!patched[0].tags.iter().any(|t| t == "draft"));

    let regex_changes = bulk_regex_replace(
        &lib,
        &[1],
        BulkTextField::Title,
        r" - Draft$",
        "",
    )
    .await
    .expect("bulk regex replace");
    assert_eq!(regex_changes.len(), 1);
    assert_eq!(regex_changes[0].after, "The Lighthouse Signal");

    // Insert a temporary duplicate with matching ISBN to test duplicate detection, then remove it.
    let dup = lib
        .add_book(NewBook {
            title: "The Lighthouse Signal (Dup)".into(),
            authors: vec!["Clara Vance".into()],
            identifiers: BTreeMap::from([("isbn".into(), "978-0-000001-04-1".into())]),
            ..Default::default()
        })
        .await
        .expect("add duplicate");
    let dup_groups = find_duplicates(&lib).await.expect("find duplicates");
    assert!(
        dup_groups
            .iter()
            .any(|g| g.kind == DuplicateKind::Isbn && g.book_ids.contains(&1) && g.book_ids.contains(&dup.id)),
        "expected ISBN duplicate group, got: {dup_groups:?}"
    );
    run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib_dir.to_str().unwrap()])
            .args(["remove", &dup.id.to_string()]),
    );

    // Save-to-disk template formatting + traversal sanitization.
    let book1 = lib.get_book(1).await.expect("get book 1");
    let book1_uuid = book1.uuid.clone().expect("book uuid");
    let save_rel = format_save_template(
        "{author}/{series}/{series_index:02d} - {title} [{id:03d}]",
        &book1,
    );
    assert_eq!(save_rel, "Clara Vance/Harbor Tales/01 - The Lighthouse Signal [001]");
    assert!(
        !format_save_template("../{author}/../../{title}", &book1).contains(".."),
        "save template must sanitize path traversal"
    );

    // Write a sidecar read-along bundle so /api/books/1/readalong returns valid data.
    let bundle = ReadAlongBundle::build(
        "faithful",
        "sha256:e2e-recording",
        vec![
            ReadAlongInterval {
                ms: 1500,
                passage: ReadAlongPassage {
                    keys: vec!["k1".into()],
                    chapter: "Chapter 1: The Lantern".into(),
                    text: "Keep the beam steady, warned Captain Mara.".into(),
                    kind: ReadAlongPassageKind::Source,
                    source_start: Some(0),
                    source_end: Some(42),
                    source_utf16_start: Some(0),
                    source_utf16_end: Some(42),
                },
            },
        ],
    )
    .expect("build readalong bundle");
    write_readalong_json_file(
        &bundle,
        &lib.root().join(&book1.path).join("faithful.readalong.json"),
    )
    .expect("write readalong bundle");

    let search_out = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib_dir.to_str().unwrap()])
            .args(["search", "tag:maritime"]),
    );
    assert_eq!(search_out.trim(), "1");
    eprintln!("[PASS] Stage 1: calibredb-rs add + custom columns + virtual library + bulk regex + dupes + save template");

    // -------------------------------------------------------------------------
    // Stage 2: ebook-convert-rs HTML/EPUB/JSON IR/FFMETADATA1
    // -------------------------------------------------------------------------
    let html_in = src_dir.join("dispatch.html");
    fs::write(
        &html_in,
        "<!DOCTYPE html><html><head><title>Harbor Dispatch</title></head><body><h1>Notice</h1><p>Calm seas ahead.</p></body></html>",
    )
    .expect("write html");
    let converted_epub = tmp.path().join("dispatch.epub");
    let converted_json = tmp.path().join("dispatch.json");
    let converted_meta = tmp.path().join("dispatch.ffmetadata");

    run_ok(
        Command::new(&convert)
            .arg(&html_in)
            .arg(&converted_epub)
            .args(["--check-spans", "--title", "Harbor Dispatch", "--author", "Clara Vance"]),
    );
    assert!(converted_epub.is_file() && fs::metadata(&converted_epub).unwrap().len() > 200);
    run_ok(
        Command::new(&convert)
            .arg(&converted_epub)
            .arg(&converted_json)
            .args(["--include-passages", "--check-spans"]),
    );
    let ir: Value = serde_json::from_str(&fs::read_to_string(&converted_json).unwrap()).unwrap();
    assert_eq!(ir["document"]["title"], "Harbor Dispatch");
    assert!(!ir["passages"].as_array().unwrap().is_empty());

    run_ok(Command::new(&convert).arg(&html_in).arg(&converted_meta));
    assert!(fs::read_to_string(&converted_meta).unwrap().starts_with(";FFMETADATA1"));

    // RSS 2.0 & Atom news-to-EPUB recipe engine.
    let rss_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0"><channel><title>Harbor Gazette</title>
<item><title>Beacon Upgraded</title><description><![CDATA[<p>New LED array installed.</p>]]></description></item>
</channel></rss>"#;
    let atom_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom"><title>Tide Notes</title>
<entry><title>Low Tide Log</title><content type="html">&lt;p&gt;Clear channel today.&lt;/p&gt;</content></entry>
</feed>"#;
    let rss_epub = issue_to_epub_bytes(&parse_feed_xml(rss_xml).expect("parse rss")).expect("rss epub");
    let rss_doc = parse_bytes(&rss_epub, BookFormat::Epub, "rss.epub", None).expect("reparse rss epub");
    assert_eq!(rss_doc.title, "Harbor Gazette");
    assert!(rss_doc.chapters.len() >= 2);
    let atom_epub = issue_to_epub_bytes(&parse_feed_xml(atom_xml).expect("parse atom")).expect("atom epub");
    let atom_doc = parse_bytes(&atom_epub, BookFormat::Epub, "atom.epub", None).expect("reparse atom epub");
    assert_eq!(atom_doc.title, "Tide Notes");

    // EPUB metadata & cover polish.
    let raw_epub = fs::read(&converted_epub).expect("read converted epub");
    let polished_epub = polish_epub_bytes(
        &raw_epub,
        &EpubMetadataUpdate {
            title: Some("Harbor Dispatch (Polished)".into()),
            authors: Some(vec!["Clara Vance".into()]),
            subjects: Some(vec!["Maritime".into()]),
            description: Some("Polished coastal bulletin.".into()),
            publisher: Some("Harbor Press".into()),
            ..Default::default()
        },
        Some(&cover_bytes),
    )
    .expect("polish epub");
    let polished_doc = parse_bytes(&polished_epub, BookFormat::Epub, "polished.epub", None).expect("reparse polished");
    assert_eq!(polished_doc.title, "Harbor Dispatch (Polished)");
    let extracted_cover = extract_cover_bytes(&polished_epub, BookFormat::Epub)
        .expect("extract cover")
        .expect("cover must exist");
    assert_eq!(extracted_cover.1, cover_bytes);
    eprintln!("[PASS] Stage 2: ebook-convert-rs + RSS/Atom news-to-EPUB + EPUB metadata/cover polish");

    // -------------------------------------------------------------------------
    // Stage 3: audiobook-rs in-process synthesis (http_hops: 0) -> 24 kHz WAV
    // -------------------------------------------------------------------------
    let story_md = src_dir.join("story.md");
    fs::write(
        &story_md,
        "# Arrival\n\n\"We reached the tower,\" whispered Mara.\n\nThe lantern flared.\n",
    )
    .expect("write story");
    let audio_out = tmp.path().join("audio");
    let audio_summary_raw = run_ok(
        Command::new(&audiobook)
            .arg(&story_md)
            .args([
                "--out-dir",
                audio_out.to_str().unwrap(),
                "--engine",
                "qwen",
                "--backend",
                "cpu",
                "--fixture",
                "--emit-wav",
                "--title",
                "The Lighthouse Signal",
                "--author",
                "Clara Vance",
            ]),
    );
    let audio_summary: Value = serde_json::from_str(&audio_summary_raw).expect("audio summary JSON");
    assert_eq!(audio_summary["in_process"], true);
    assert_eq!(audio_summary["http_hops"], 0);
    assert_eq!(audio_summary["sample_rate"], 24_000);
    let wav = fs::read(audio_out.join("audiobook.wav")).expect("read audiobook.wav");
    assert!(wav.len() > 44 && &wav[0..4] == b"RIFF" && &wav[8..12] == b"WAVE");
    let ffmeta = fs::read_to_string(audio_out.join("ffmetadata.txt")).expect("read ffmetadata");
    assert!(ffmeta.starts_with(";FFMETADATA1") && ffmeta.contains("TIMEBASE=1/24000"));
    eprintln!("[PASS] Stage 3: audiobook-rs in-process (http_hops=0) -> 24kHz WAV + FFMETADATA1");

    // -------------------------------------------------------------------------
    // Stage 4: Live calibre-server-rs (ephemeral loopback port 0, auth enabled)
    // -------------------------------------------------------------------------
    let auth_db = Arc::new(AuthDb::open(&state_dir.join("auth.db")).await.expect("open auth.db"));
    let dist_dir = web_dist_dir();
    let serve_web_dir = if dist_dir.join("index.html").is_file() {
        Some(dist_dir)
    } else {
        None
    };

    let state = AppState::new(lib, "E2E Hosted Library")
        .with_state_dir(Some(state_dir.clone()))
        .with_auth_db(auth_db)
        .with_auth_required(true)
        .with_web_dir(serve_web_dir.clone())
        .with_translator(Arc::new(E2eMockTranslator))
        .with_research_state(Arc::new(
            ResearchState::new().with_research_backend(Arc::new(E2eMockResearcher)),
        ));
    let router = build_router(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local_addr");
    let server_task = tokio::spawn(async move {
        axum::serve(listener, router).await.expect("server failed");
    });

    // 4a. Unauthenticated /api/books -> 401
    let r = http_request(addr, "GET", "/api/books", &[], &[]).await;
    assert_eq!(r.status, 401);

    // 4b. Bootstrap admin + login JWT
    let reg = http_json(
        addr,
        "POST",
        "/api/auth/register",
        None,
        &json!({ "username": "e2e-admin", "password": "e2e-strong-password" }),
    )
    .await;
    assert_eq!(reg.status, 201);
    assert_eq!(reg.json()["user"]["role"], "admin");

    let login = http_json(
        addr,
        "POST",
        "/api/auth/login",
        None,
        &json!({ "username": "e2e-admin", "password": "e2e-strong-password" }),
    )
    .await;
    assert_eq!(login.status, 200);
    let token = login.json()["token"].as_str().unwrap().to_string();
    let bearer = format!("Bearer {token}");

    // 4c. Static SPA & WASM bundle (when dist/ is built)
    if serve_web_dir.is_some() {
        let index_resp = http_request(addr, "GET", "/", &[], &[]).await;
        assert_eq!(index_resp.status, 200);
        assert!(index_resp.header("content-type").unwrap_or("").contains("text/html"));

        let wasm_resp = http_request(addr, "GET", "/calibre_web_bg.wasm", &[], &[]).await;
        assert_eq!(wasm_resp.status, 200);
        assert!(wasm_resp.header("content-type").unwrap_or("").contains("application/wasm"));
        assert_eq!(&wasm_resp.body[..4], b"\x00asm");
    }

    // 4d. Library search API
    let books = http_request(
        addr,
        "GET",
        "/api/books?q=tag:maritime",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(books.status, 200);
    assert_eq!(books.json()["total"], 1);
    assert_eq!(books.json()["books"][0]["title"], "The Lighthouse Signal");

    // 4d-ii. SeaORM Annotations CRUD + Markdown/Obsidian export + In-Book Search + Spoiler-Safe Fictionary
    let ann_create_hl = http_json(
        addr,
        "POST",
        "/api/books/1/annotations",
        Some(&bearer),
        &json!({
            "chapter_index": 0,
            "start_offset": 0,
            "end_offset": 40,
            "color": "yellow",
            "kind": "highlight",
            "quote": "Keep the beam steady, warned Captain Mara",
            "note": "Opening lighthouse tension"
        }),
    )
    .await;
    assert_eq!(ann_create_hl.status, 201);
    let hl_id = ann_create_hl.json()["annotation"]["id"].as_i64().unwrap();

    let ann_create_bm = http_json(
        addr,
        "POST",
        "/api/books/1/annotations",
        Some(&bearer),
        &json!({
            "chapter_index": 0,
            "start_offset": 41,
            "end_offset": 60,
            "color": "blue",
            "kind": "bookmark",
            "quote": "Thomas adjusted the brass lens",
            "note": "Resume here"
        }),
    )
    .await;
    assert_eq!(ann_create_bm.status, 201);
    let bm_id = ann_create_bm.json()["annotation"]["id"].as_i64().unwrap();

    let ann_list = http_request(
        addr,
        "GET",
        "/api/books/1/annotations",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(ann_list.status, 200);
    assert_eq!(ann_list.json()["annotations"].as_array().unwrap().len(), 2);

    let ann_md = http_request(
        addr,
        "GET",
        "/api/books/1/annotations/export.md",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(ann_md.status, 200);
    assert!(ann_md.header("content-type").unwrap_or("").contains("text/markdown"));
    let md_text = String::from_utf8(ann_md.body).unwrap();
    assert!(md_text.starts_with("---\n") && md_text.contains("#highlight/yellow") && md_text.contains("#bookmark/blue"));
    assert!(md_text.contains("Opening lighthouse tension"));

    let ann_del = http_request(
        addr,
        "DELETE",
        &format!("/api/books/1/annotations/{bm_id}"),
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(ann_del.status, 200);
    let ann_after_del = http_request(
        addr,
        "GET",
        "/api/books/1/annotations",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(ann_after_del.json()["annotations"].as_array().unwrap().len(), 1);
    assert_eq!(ann_after_del.json()["annotations"][0]["id"], hl_id);

    let inbook_search = http_request(
        addr,
        "GET",
        "/api/books/1/search?q=cipher",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(inbook_search.status, 200);
    assert_eq!(inbook_search.json()["total"], 1);
    assert_eq!(inbook_search.json()["results"][0]["chapter_index"], 1);

    let fict_ch0 = http_request(
        addr,
        "GET",
        "/api/books/1/fictionary?q=Elena&max_chapter=0",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(fict_ch0.status, 200);
    assert_eq!(fict_ch0.json()["total"], 0);
    assert!(!String::from_utf8_lossy(&fict_ch0.body).contains("cipher"));

    let fict_ch1 = http_request(
        addr,
        "GET",
        "/api/books/1/fictionary?q=Elena&max_chapter=1",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(fict_ch1.status, 200);
    assert_eq!(fict_ch1.json()["total"], 1);

    // 4e. Whispersync position sync
    let sync_uri = format!("/api/sync/position/{book1_uuid}");
    let put_sync = http_json(
        addr,
        "PUT",
        &sync_uri,
        Some(&bearer),
        &json!({
            "edition": "faithful",
            "recording_sha256": "sha256:e2e-recording",
            "source_anchor": "ch1.xhtml#1",
            "offset_ms": 12_345,
            "updated_at": "2026-12-25T00:00:00Z"
        }),
    )
    .await;
    assert_eq!(put_sync.status, 200);
    assert_eq!(put_sync.json()["applied"], true);

    let get_sync = http_request(addr, "GET", &sync_uri, &[("Authorization", &bearer)], &[]).await;
    assert_eq!(get_sync.status, 200);
    assert_eq!(get_sync.json()["positions"][0]["offset_ms"], 12_345);

    // 4f. Live Studio Cast + SSE + Mid-Run Revision + A/B Take Select + Undo/Redo
    let cast_put = http_json(
        addr,
        "PUT",
        "/api/books/1/audiobook/cast",
        Some(&bearer),
        &json!({
            "cast": [{ "speaker": "Mara", "voice_id": "voice-mara-01", "style": "steady" }]
        }),
    )
    .await;
    assert_eq!(cast_put.status, 200);

    let start_job = http_json(
        addr,
        "POST",
        "/api/books/1/audiobook/jobs",
        Some(&bearer),
        &json!({ "max_chunks": 2, "step_delay_ms": 2 }),
    )
    .await;
    assert_eq!(start_job.status, 202);
    let job_id = start_job.json()["job_id"].as_str().unwrap().to_string();
    let chunks_uri = format!("/api/books/1/audiobook/jobs/{job_id}/chunks");

    let mut chunks_val = Value::Null;
    for _ in 0..100 {
        let cr = http_request(addr, "GET", &chunks_uri, &[("Authorization", &bearer)], &[]).await;
        assert_eq!(cr.status, 200);
        chunks_val = cr.json();
        if chunks_val["status"] == "completed"
            && chunks_val["chunks"].as_array().is_some_and(|c| !c.is_empty())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let c0_id = chunks_val["chunks"][0]["chunk_id"].as_str().unwrap().to_string();

    let rev = http_json(
        addr,
        "POST",
        &format!("/api/books/1/audiobook/jobs/{job_id}/revisions"),
        Some(&bearer),
        &json!({
            "chunk_id": c0_id,
            "speaker": "Mara",
            "mood": "anger",
            "intensity": 2,
            "pace": "slow",
            "pause_ms": 250,
            "text_override": "Keep the beam steady right now!",
            "reroll": true
        }),
    )
    .await;
    assert_eq!(
        rev.status,
        200,
        "revision failed: {}",
        String::from_utf8_lossy(&rev.body)
    );

    let sse = http_read_sse_until(
        addr,
        &format!("/api/books/1/audiobook/jobs/{job_id}/events"),
        &bearer,
        &["event: synthesis", "event: complete", "event: revision"],
        Duration::from_secs(5),
    )
    .await;
    assert!(sse.contains("event: synthesis"), "missing synthesis in SSE:\n{sse}");
    assert!(sse.contains("event: complete"), "missing complete in SSE:\n{sse}");
    assert!(sse.contains("event: revision"), "missing revision in SSE:\n{sse}");

    let sel = http_json(
        addr,
        "POST",
        &format!("{chunks_uri}/{c0_id}/select-take"),
        Some(&bearer),
        &json!({ "take_index": 0 }),
    )
    .await;
    assert_eq!(sel.status, 200);
    assert_eq!(sel.json()["chunk"]["active_take_index"], 0);

    let undo = http_request(
        addr,
        "POST",
        &format!("/api/books/1/audiobook/jobs/{job_id}/undo"),
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(undo.status, 200);
    assert_eq!(undo.json()["chunks"][0]["active_take_index"], 1);

    let redo = http_request(
        addr,
        "POST",
        &format!("/api/books/1/audiobook/jobs/{job_id}/redo"),
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(redo.status, 200);
    assert_eq!(redo.json()["chunks"][0]["active_take_index"], 0);

    // 4g. OPDS 1.2 & 2.0 with Basic Auth
    let opds_unauth = http_request(addr, "GET", "/opds", &[], &[]).await;
    assert_eq!(opds_unauth.status, 401);
    let basic = basic_auth("e2e-admin", "e2e-strong-password");
    let opds1 = http_request(addr, "GET", "/opds/all", &[("Authorization", &basic)], &[]).await;
    assert_eq!(opds1.status, 200);
    assert!(String::from_utf8_lossy(&opds1.body).contains("The Lighthouse Signal"));

    let opds2 = http_request(addr, "GET", "/opds/v2/books", &[("Authorization", &basic)], &[]).await;
    assert_eq!(opds2.status, 200);
    assert_eq!(opds2.json()["publications"].as_array().unwrap().len(), 1);

    // 4h. HTTP Range 206 & 416
    let r206 = http_request(
        addr,
        "GET",
        "/api/books/1/format/m4b",
        &[("Authorization", &bearer), ("Range", "bytes=0-31")],
        &[],
    )
    .await;
    assert_eq!(r206.status, 206);
    assert_eq!(r206.header("content-range"), Some("bytes 0-31/1024"));
    assert_eq!(r206.body, m4b_bytes[0..32]);

    let r416 = http_request(
        addr,
        "GET",
        "/api/books/1/format/m4b",
        &[("Authorization", &bearer), ("Range", "bytes=5000-6000")],
        &[],
    )
    .await;
    assert_eq!(r416.status, 416);

    // -------------------------------------------------------------------------
    // Stage 7: AI Book Research -> Apply -> Cover Generate (alt_text) -> Preview -> Apply + EPUB Polish
    // -------------------------------------------------------------------------
    let gaps_resp = http_request(
        addr,
        "GET",
        "/api/books/1/gaps",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(gaps_resp.status, 200);
    assert!(
        gaps_resp.json()["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g == "missing_cover" || g == "missing_synopsis" || g == "missing_isbn")
    );

    let research_resp = http_json(
        addr,
        "POST",
        "/api/books/1/research",
        Some(&bearer),
        &json!({ "include_excerpt": true }),
    )
    .await;
    assert_eq!(research_resp.status, 200);
    let research_json = research_resp.json();
    assert_eq!(research_json["research"]["publisher"], "Northlight Press");

    let apply_research_resp = http_json(
        addr,
        "POST",
        "/api/books/1/research/apply",
        Some(&bearer),
        &json!({
            "research": research_json["research"],
            "selection": {
                "series": true,
                "publisher": true,
                "isbn": true,
                "language": true,
                "synopsis": true,
                "tags": true,
                "overwrite_existing": true,
                "polish_epub": true
            }
        }),
    )
    .await;
    assert_eq!(apply_research_resp.status, 200);
    assert_eq!(apply_research_resp.json()["polished_epub"], true);
    assert_eq!(apply_research_resp.json()["book"]["publisher"], "Northlight Press");

    let cov_gen_resp = http_json(
        addr,
        "POST",
        "/api/books/1/cover/generate",
        Some(&bearer),
        &json!({
            "style": "classic_editorial",
            "backend": "procedural",
            "count": 1,
            "seed": 777,
            "brief": research_json["research"]["cover_art_brief"]
        }),
    )
    .await;
    assert_eq!(cov_gen_resp.status, 200);
    let cov_cand = cov_gen_resp.json()["candidates"][0].clone();
    let cand_id = cov_cand["candidate_id"].as_str().unwrap().to_string();
    let preview_url = cov_cand["preview_url"].as_str().unwrap().to_string();
    let alt_text = cov_cand["alt_text"].as_str().unwrap().to_string();
    assert!(!alt_text.is_empty(), "generated cover must include screen-reader alt_text");
    assert!(alt_text.contains("The Lighthouse Signal"));

    let preview_resp = http_request(
        addr,
        "GET",
        &preview_url,
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(preview_resp.status, 200);
    assert_eq!(preview_resp.header("content-type"), Some("image/jpeg"));
    assert_eq!(&preview_resp.body[..3], &[0xFF, 0xD8, 0xFF]);

    let cov_apply_resp = http_json(
        addr,
        "POST",
        "/api/books/1/cover/apply",
        Some(&bearer),
        &json!({ "candidate_id": cand_id, "polish_epub": true }),
    )
    .await;
    assert_eq!(cov_apply_resp.status, 200);
    assert_eq!(cov_apply_resp.json()["has_cover"], true);
    assert_eq!(cov_apply_resp.json()["polished_epub"], true);
    assert_eq!(cov_apply_resp.json()["alt_text"], alt_text);

    // Verify CLI --screen-reader plain output mode works end-to-end on the library.
    let cli_cov_out = run_ok(
        Command::new(bin_path("calibredb-rs"))
            .arg("--screen-reader")
            .arg("--with-library")
            .arg(&lib_dir)
            .args(["generate-cover", "1", "--backend", "procedural", "--style", "art_deco"]),
    );
    assert!(cli_cov_out.contains("Alt text:") && !cli_cov_out.contains("\x1b["));

    eprintln!("[PASS] Stage 7: gaps -> research -> apply+polish -> cover/generate(alt_text) -> preview(JPEG) -> cover/apply+polish + CLI --screen-reader");

    // -------------------------------------------------------------------------
    // Stage 8: Home Media Servers (CRUD, token masking, mock Jellyfin sync, NFO export) + Design default voice
    // -------------------------------------------------------------------------
    let voices_s8 = http_request(
        addr,
        "GET",
        "/api/ai/voices",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(voices_s8.status, 200);
    assert_eq!(voices_s8.json()["default_voice"]["id"], DEFAULT_DESIGN_VOICE_ID);

    let mock_jf = axum::Router::new()
        .route(
            "/System/Info",
            axum::routing::get(|| async {
                axum::Json(json!({ "ServerName": "E2E-Jellyfin", "Version": "10.10.0" }))
            }),
        )
        .route(
            "/Users/{uid}/Views",
            axum::routing::get(|| async {
                axum::Json(json!({
                    "Items": [{ "Id": "lib-1", "Name": "Books", "CollectionType": "books" }]
                }))
            }),
        )
        .route(
            "/Users/{uid}/Items",
            axum::routing::get(|| async {
                axum::Json(json!({
                    "Items": [{
                        "Id": "jf-item-1",
                        "Name": "The Lighthouse Signal",
                        "Type": "Book",
                        "Artists": ["Clara Vance"],
                        "RunTimeTicks": 10_000_000_000_i64,
                        "UserData": {
                            "PlaybackPositionTicks": 5_000_000_000_i64,
                            "Played": false,
                            "LastPlayedDate": "2026-12-25T01:00:00Z"
                        }
                    }]
                }))
            }),
        );
    let jf_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock jf");
    let jf_addr = jf_listener.local_addr().expect("jf addr");
    let jf_task = tokio::spawn(async move {
        let _ = axum::serve(jf_listener, mock_jf).await;
    });

    let ms_secret = "jf_e2e_secret_token_4242";
    let ms_create = http_json(
        addr,
        "POST",
        "/api/media-servers",
        Some(&bearer),
        &json!({
            "name": "E2E Jellyfin",
            "kind": "jellyfin",
            "base_url": format!("http://{jf_addr}"),
            "api_token": ms_secret,
            "user_id": "u1",
            "sync_direction": "two_way"
        }),
    )
    .await;
    assert_eq!(ms_create.status, 201);
    assert!(!String::from_utf8_lossy(&ms_create.body).contains(ms_secret));
    let ms_id = ms_create.json()["server"]["id"].as_str().unwrap().to_string();

    let ms_list = http_request(
        addr,
        "GET",
        "/api/media-servers",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(ms_list.status, 200);
    assert!(!String::from_utf8_lossy(&ms_list.body).contains(ms_secret));
    assert_eq!(ms_list.json()["servers"][0]["has_token"], true);

    let ms_test = http_json(
        addr,
        "POST",
        &format!("/api/media-servers/{ms_id}/test"),
        Some(&bearer),
        &json!({}),
    )
    .await;
    assert_eq!(ms_test.status, 200);
    assert_eq!(ms_test.json()["ok"], true);

    let ms_sync = http_json(
        addr,
        "POST",
        &format!("/api/media-servers/{ms_id}/sync"),
        Some(&bearer),
        &json!({ "direction": "two_way" }),
    )
    .await;
    assert_eq!(ms_sync.status, 200);
    assert_eq!(ms_sync.json()["matched"], 1);
    assert_eq!(ms_sync.json()["pulled"], 1);

    let nfo_dir = tmp.path().join("e2e_nfo");
    let ms_nfo = http_json(
        addr,
        "POST",
        &format!("/api/media-servers/{ms_id}/export-nfo"),
        Some(&bearer),
        &json!({ "out_dir": nfo_dir.to_string_lossy() }),
    )
    .await;
    assert_eq!(ms_nfo.status, 200);
    assert_eq!(ms_nfo.json()["exported_books"], 1);
    jf_task.abort();
    eprintln!("[PASS] Stage 8: Home Media Servers CRUD/masking/sync/NFO + Design default voice");

    // -------------------------------------------------------------------------
    // Stage 9: 150 Global Languages, Hebrew cantillation/niqqud, Japanese furigana, gemini-4-neon
    // -------------------------------------------------------------------------
    let langs_resp = http_request(
        addr,
        "GET",
        "/api/i18n/languages",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(langs_resp.status, 200);
    let langs_json = langs_resp.json();
    assert!(langs_json["total"].as_u64().unwrap() >= 150);
    assert!(langs_json["population_coverage_pct"].as_f64().unwrap() >= 99.0);
    assert_eq!(langs_json["default_model"], "gemini-4-neon");

    let script_resp = http_json(
        addr,
        "POST",
        "/api/i18n/analyze-script",
        Some(&bearer),
        &json!({ "text": "בְּרֵאשִׁ֖ית בָּרָ֣א" }),
    )
    .await;
    assert_eq!(script_resp.status, 200);
    assert!(script_resp.json()["cantillation_mark_count"].as_u64().unwrap() > 0);
    assert!(script_resp.json()["vocalization_mark_count"].as_u64().unwrap() > 0);
    assert_eq!(script_resp.json()["recommended_direction"], "rtl");

    let tr_resp = http_json(
        addr,
        "POST",
        "/api/books/1/translate",
        Some(&bearer),
        &json!({
            "text": "She quietly opened the book.",
            "target_lang": "ja",
            "include_furigana": true
        }),
    )
    .await;
    assert_eq!(tr_resp.status, 200);
    assert_eq!(tr_resp.json()["model_used"], "gemini-4-neon");
    assert!(tr_resp.json()["ruby_html"].as_str().unwrap().contains("<ruby>"));
    eprintln!("[PASS] Stage 9: 150 languages (>=99%) + Hebrew cantillation/niqqud + Japanese furigana + gemini-4-neon");

    // -------------------------------------------------------------------------
    // Stage 10: Upstream Calibre Parity endpoints
    // -------------------------------------------------------------------------
    let tb_resp = http_request(
        addr,
        "GET",
        "/api/library/tag-browser",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(tb_resp.status, 200);
    assert!(tb_resp.json()["categories"].as_array().unwrap().len() >= 9);

    let ss_save = http_json(
        addr,
        "POST",
        "/api/library/saved-searches",
        Some(&bearer),
        &json!({ "name": "MaritimeFavs", "query": "tag:maritime" }),
    )
    .await;
    assert_eq!(ss_save.status, 201);
    let ss_list = http_request(
        addr,
        "GET",
        "/api/library/saved-searches",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(ss_list.json()["searches"]["MaritimeFavs"], "tag:maritime");

    for fmt in ["csv", "bibtex", "epub"] {
        let cat = http_request(
            addr,
            "GET",
            &format!("/api/library/catalog?format={fmt}"),
            &[("Authorization", &bearer)],
            &[],
        )
        .await;
        assert_eq!(cat.status, 200, "catalog {fmt} failed");
        assert!(!cat.body.is_empty());
    }

    let chk = http_json(addr, "POST", "/api/library/check", Some(&bearer), &json!({})).await;
    assert_eq!(chk.status, 200);

    let global_ann = http_request(
        addr,
        "GET",
        "/api/annotations",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(global_ann.status, 200);
    assert!(!global_ann.json()["annotations"].as_array().unwrap().is_empty());

    let sim = http_request(
        addr,
        "GET",
        "/api/books/1/similar",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(sim.status, 200);
    let rnd = http_request(
        addr,
        "GET",
        "/api/library/random",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(rnd.status, 200);
    assert_eq!(rnd.json()["book"]["id"], 1);

    let tmpl = http_json(
        addr,
        "POST",
        "/api/library/template-test",
        Some(&bearer),
        &json!({ "book_id": 1, "template": "{title}" }),
    )
    .await;
    assert_eq!(tmpl.status, 200);
    assert_eq!(tmpl.json()["result"], "The Lighthouse Signal");

    let ed_files = http_request(
        addr,
        "GET",
        "/api/books/1/editor/files",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(ed_files.status, 200);
    assert!(!ed_files.json()["entries"].as_array().unwrap().is_empty());
    let ed_check = http_json(
        addr,
        "POST",
        "/api/books/1/editor/check",
        Some(&bearer),
        &json!({}),
    )
    .await;
    assert_eq!(ed_check.status, 200);
    eprintln!("[PASS] Stage 10: Calibre Parity (tag-browser, saved-searches, catalog csv/bibtex/epub, check, annotations, similar/random, template-test, EPUB editor)");

    // -------------------------------------------------------------------------
    // Stage 11: Multi-Sample User Voice Cloning (Qwen3-TTS + OmniVoice) + /api/tts/speak
    // -------------------------------------------------------------------------
    let sine_pcm: Vec<f32> = (0..12_000)
        .map(|i| ((i as f32 / 24_000.0) * 2.0 * std::f32::consts::PI * 330.0).sin() * 0.4)
        .collect();
    let sample_wav = encode_wav_pcm16_mono(&sine_pcm, 24_000);
    let sample_b64 = base64_encode(&sample_wav);

    let clone_resp = http_json(
        addr,
        "POST",
        "/api/ai/voices/clone",
        Some(&bearer),
        &json!({
            "name": "E2E Narrator",
            "language": "en",
            "engine_target": "both",
            "samples": [
                { "label": "Warm", "audio_wav_base64": sample_b64, "transcript": "Hello from the warm lighthouse." }
            ],
            "set_as_default": false
        }),
    )
    .await;
    assert_eq!(clone_resp.status, 201);
    let cloned_id = clone_resp.json()["voice"]["id"].as_str().unwrap().to_string();
    assert_eq!(clone_resp.json()["voice"]["sample_count"], 1);

    let add_sample = http_json(
        addr,
        "POST",
        &format!("/api/ai/voices/{cloned_id}/samples"),
        Some(&bearer),
        &json!({ "label": "Calm", "audio_wav_base64": sample_b64, "transcript": "The sea stayed calm." }),
    )
    .await;
    assert_eq!(add_sample.status, 200);
    assert_eq!(add_sample.json()["voice"]["sample_count"], 2);

    for engine in ["qwen3_tts_1_7b", "omnivoice"] {
        let prev = http_json(
            addr,
            "POST",
            &format!("/api/ai/voices/{cloned_id}/preview"),
            Some(&bearer),
            &json!({ "text": "Testing cloned voice preview.", "engine": engine }),
        )
        .await;
        assert_eq!(prev.status, 200, "preview failed on {engine}");
        assert_eq!(prev.header("content-type"), Some("audio/wav"));
        assert_eq!(&prev.body[..4], b"RIFF");
    }

    let speak = http_json(
        addr,
        "POST",
        "/api/tts/speak",
        Some(&bearer),
        &json!({ "text": "Neural read-aloud check.", "engine": "omnivoice" }),
    )
    .await;
    assert_eq!(speak.status, 200);
    assert_eq!(speak.header("content-type"), Some("audio/wav"));
    assert_eq!(&speak.body[..4], b"RIFF");
    eprintln!("[PASS] Stage 11: Multi-sample voice cloning (2 samples) + preview WAV on Qwen3-TTS & OmniVoice + /api/tts/speak");

    // -------------------------------------------------------------------------
    // Stage 12: Python Calibre Switchover discovery + Single-file .calibre-backup.db
    //           (create -> download SQLite magic bytes -> inspect -> verify -> restore + CLI verify)
    // -------------------------------------------------------------------------
    let disc_home = tmp.path().join("disc_home");
    let disc_cfg = disc_home.join(".config").join("calibre");
    fs::create_dir_all(&disc_cfg).expect("disc cfg");
    fs::write(
        disc_cfg.join("global.py.json"),
        json!({ "library_path": lib_dir }).to_string(),
    )
    .expect("write global.py.json");
    let disc_home_encoded: String = disc_home
        .to_string_lossy()
        .bytes()
        .flat_map(|b| {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' {
                vec![b as char]
            } else {
                format!("%{b:02X}").chars().collect()
            }
        })
        .collect();
    let disc_resp = http_request(
        addr,
        "GET",
        &format!("/api/migrate/discover?home={disc_home_encoded}"),
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(disc_resp.status, 200);
    assert_eq!(disc_resp.json()["libraries"].as_array().unwrap().len(), 1);

    let bkp_create = http_json(
        addr,
        "POST",
        "/api/library/backup/create",
        Some(&bearer),
        &json!({
            "include_state": true,
            "include_voices": true,
            "notes": "E2E Stage 12 full backup"
        }),
    )
    .await;
    assert_eq!(
        bkp_create.status,
        200,
        "backup/create failed: body={}",
        String::from_utf8_lossy(&bkp_create.body)
    );
    let bkp_path = bkp_create.json()["backup_path"].as_str().unwrap().to_string();
    assert!(Path::new(&bkp_path).is_file());

    let bkp_dl = http_request(
        addr,
        "GET",
        "/api/library/backup/download",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(bkp_dl.status, 200);
    assert!(
        bkp_dl.body.starts_with(b"SQLite format 3\0"),
        "downloaded backup must start with SQLite magic bytes"
    );

    let bkp_inspect = http_json(
        addr,
        "POST",
        "/api/library/backup/inspect",
        Some(&bearer),
        &json!({ "backup_path": bkp_path }),
    )
    .await;
    assert_eq!(bkp_inspect.status, 200);
    assert_eq!(bkp_inspect.json()["book_count"], 1);

    let bkp_verify = http_json(
        addr,
        "POST",
        "/api/library/backup/verify",
        Some(&bearer),
        &json!({ "backup_path": bkp_path }),
    )
    .await;
    assert_eq!(bkp_verify.status, 200);
    assert_eq!(bkp_verify.json()["ok"], true);

    let bkp_restored_lib = tmp.path().join("stage12_restored_lib");
    let bkp_restored_state = tmp.path().join("stage12_restored_state");
    let bkp_restore = http_json(
        addr,
        "POST",
        "/api/library/backup/restore",
        Some(&bearer),
        &json!({
            "backup_path": bkp_path,
            "target_library_dir": bkp_restored_lib,
            "target_state_dir": bkp_restored_state,
            "overwrite": false
        }),
    )
    .await;
    assert_eq!(bkp_restore.status, 200);
    assert_eq!(bkp_restore.json()["verified_book_count"], 1);
    assert!(bkp_restored_lib.join("metadata.db").is_file());

    let cli_verify_out = run_ok(
        Command::new(&calibredb).args(["backup", "verify", &bkp_path, "--for-machine"]),
    );
    let cli_verify_json: Value = serde_json::from_str(&cli_verify_out).expect("cli verify json");
    assert_eq!(cli_verify_json["ok"], true);
    eprintln!("[PASS] Stage 12: Python Calibre discovery + .calibre-backup.db create/download(SQLite)/inspect/verify/restore + calibredb-rs backup verify");

    server_task.abort();
    let _ = server_task.await;
    eprintln!("[PASS] Stage 4: live calibre-server-rs (port {}) auth + SPA/WASM + search + annotations/md/in-book-search/spoiler-safe-fictionary + Whispersync + Studio SSE/rev/A-B/undo-redo + OPDS 1.2/2.0 + Range 206/416", addr.port());

    // -------------------------------------------------------------------------
    // Stage 5: OpenAudible + Kindle + .crlib.zip lossless round-trips (0 loss)
    // -------------------------------------------------------------------------
    let lib_s5 = Library::open(&lib_dir).await.expect("reopen library for stage 5");
    let lib_s5_uuid = library_uuid(&lib_s5).await.expect("library uuid");
    let expected_offset_ms = 12_345u64;
    let expected_anchor = "ch1.xhtml#1";
    let expected_sha = "sha256:e2e-recording";
    let expected_quote = "Keep the beam steady, warned Captain Mara";
    let expected_note = "Opening lighthouse tension";

    let mut anchor_store = AnchorStore::open(state_dir.join("anchors_s5.json")).expect("open anchor store");
    anchor_store
        .record_mark(ReadingMark {
            schema_version: MARK_SCHEMA_VERSION,
            library_uuid: lib_s5_uuid.clone(),
            book_uuid: book1_uuid.clone(),
            edition: Edition::Faithful,
            recording_sha256: expected_sha.into(),
            source_anchor: expected_anchor.into(),
            offset_ms: expected_offset_ms,
            updated_at_ms: 1_766_630_000_000,
        })
        .expect("record mark");
    anchor_store.save().expect("save anchor store");

    // 5a. OpenAudible Export & Reimport
    let oa_dir = tmp.path().join("oa_export");
    let oa_lib_dir = tmp.path().join("oa_reimport_lib");
    let oa_exp = export_openaudible_library(&lib_s5, &anchor_store, &oa_dir)
        .await
        .expect("export OpenAudible");
    assert_eq!(oa_exp.books_exported, 1);
    assert_eq!(oa_exp.positions_exported, 1);
    let oa_lib = Library::create(&oa_lib_dir).await.expect("create oa lib");
    let mut oa_store = AnchorStore::open(state_dir.join("oa_anchors.json")).expect("open oa store");
    let oa_imp = import_openaudible_library(&oa_dir, &oa_lib, &mut oa_store)
        .await
        .expect("import OpenAudible");
    assert_eq!(oa_imp.books_imported, 1);
    assert_eq!(oa_imp.positions_restored, 1);
    let oa_lib_uuid = library_uuid(&oa_lib).await.expect("oa lib uuid");
    let oa_book = oa_lib.list_books().await.expect("oa list").pop().expect("oa book");
    let oa_mark = oa_store
        .latest_for_book(&oa_lib_uuid, oa_book.uuid.as_deref().unwrap())
        .expect("oa mark");
    assert_eq!(oa_mark.offset_ms, expected_offset_ms);
    assert_eq!(oa_mark.source_anchor, expected_anchor);
    assert_eq!(oa_mark.recording_sha256, expected_sha);

    // 5b. Kindle documents/ + My Clippings.txt + .sdr/ Export & Reimport
    let kindle_dir = tmp.path().join("kindle_root");
    let kindle_lib_dir = tmp.path().join("kindle_reimport_lib");
    let clips = vec![KindleClipping {
        title: "The Lighthouse Signal".into(),
        author: "Clara Vance".into(),
        kind: ClippingKind::Highlight,
        page: Some("12".into()),
        location: Some("140-148".into()),
        added_on: Some("Friday, December 25, 2026".into()),
        body: expected_quote.into(),
    }];
    let k_exp = export_to_kindle(&lib_s5, &anchor_store, &clips, &kindle_dir)
        .await
        .expect("export to kindle");
    assert_eq!(k_exp.books_exported, 1);
    assert_eq!(k_exp.positions_written, 1);
    assert_eq!(k_exp.clippings_written, 1);
    assert!(kindle_dir.join("documents/My Clippings.txt").is_file());
    assert!(
        kindle_dir
            .join("documents/Clara Vance/The Lighthouse Signal.sdr/calibre_position.json")
            .is_file()
    );

    let k_lib = Library::create(&kindle_lib_dir).await.expect("create kindle lib");
    let mut k_store = AnchorStore::open(state_dir.join("k_anchors.json")).expect("open k store");
    let k_imp = import_from_kindle(&kindle_dir, &k_lib, &mut k_store)
        .await
        .expect("import from kindle");
    assert_eq!(k_imp.books_imported, 1);
    assert_eq!(k_imp.positions_restored, 1);
    assert_eq!(k_imp.clippings_imported, 1);
    let k_lib_uuid = library_uuid(&k_lib).await.expect("k lib uuid");
    let k_book = k_lib.list_books().await.expect("k list").pop().expect("k book");
    let k_book_uuid = k_book.uuid.clone().unwrap();
    let k_mark = k_store.latest_for_book(&k_lib_uuid, &k_book_uuid).expect("k mark");
    assert_eq!(k_mark.offset_ms, expected_offset_ms);
    assert_eq!(k_mark.source_anchor, expected_anchor);
    assert_eq!(load_imported_clippings(&k_lib, &k_book_uuid).await, clips);

    // 5c. Portable .crlib.zip Archive Round-Trip
    let crlib_path = tmp.path().join("lighthouse.crlib.zip");
    let port_lib_dir = tmp.path().join("portable_reimport_lib");
    let portable_anns = vec![PortableAnnotation {
        book_uuid: book1_uuid.clone(),
        chapter_index: 0,
        start_offset: 0,
        end_offset: 40,
        color: "yellow".into(),
        kind: "highlight".into(),
        quote: expected_quote.into(),
        note: expected_note.into(),
        created_at: "2026-12-25T00:00:00Z".into(),
    }];
    let p_exp = export_portable_archive(&lib_s5, &anchor_store, &portable_anns, &crlib_path)
        .await
        .expect("export portable archive");
    assert_eq!(p_exp.books_exported, 1);
    assert_eq!(p_exp.marks_exported, 1);
    assert_eq!(p_exp.annotations_exported, 1);

    let p_lib = Library::create(&port_lib_dir).await.expect("create portable lib");
    let mut p_store = AnchorStore::open(state_dir.join("p_anchors.json")).expect("open p store");
    let p_imp = import_portable_archive(&crlib_path, &p_lib, &mut p_store)
        .await
        .expect("import portable archive");
    assert_eq!(p_imp.books_imported, 1);
    assert_eq!(p_imp.custom_columns_imported, 1);
    assert_eq!(p_imp.marks_restored, 1);
    assert_eq!(p_imp.annotations_imported, 1);
    let p_lib_uuid = library_uuid(&p_lib).await.expect("p lib uuid");
    let p_book = p_lib.list_books().await.expect("p list").pop().expect("p book");
    let p_book_uuid = p_book.uuid.clone().unwrap();
    let p_mark = p_store.latest_for_book(&p_lib_uuid, &p_book_uuid).expect("p mark");
    assert_eq!(p_mark.offset_ms, expected_offset_ms);
    assert_eq!(p_mark.source_anchor, expected_anchor);
    assert_eq!(p_mark.edition, Edition::Faithful);
    assert_eq!(
        p_lib.get_custom_values("narrator").await.unwrap().get(&p_book.id),
        Some(&CustomColumnValue::Text("Julian Grey".into()))
    );
    assert_eq!(
        p_lib.list_virtual_libraries().await.unwrap().get("maritime_shelf").map(String::as_str),
        Some("tag:maritime")
    );
    let p_anns = load_portable_annotations(&p_lib, &p_book_uuid).await;
    assert_eq!(p_anns.len(), 1);
    assert_eq!(p_anns[0].quote, expected_quote);
    assert_eq!(p_anns[0].note, expected_note);

    drop(p_lib);
    drop(k_lib);
    drop(oa_lib);
    drop(lib_s5);
    eprintln!("[PASS] Stage 5: OpenAudible + Kindle (documents/My Clippings.txt/.sdr) + .crlib.zip lossless round-trip (offset_ms={expected_offset_ms}, 0 loss)");

    // -------------------------------------------------------------------------
    // Stage 6: calibre-migrate-rs dry-run & apply leaving source untouched
    // -------------------------------------------------------------------------
    let source_before = snapshot_tree(&lib_dir);

    let dry_run = execute_migration(&MigrationOptions {
        source: lib_dir.clone(),
        target: migrate_dir.clone(),
        apply: false,
        readalong_dir: None,
        rollback_dir: None,
    })
    .await
    .expect("migration dry-run");
    assert!(!dry_run.applied);
    assert_eq!(dry_run.plan.book_count, 1);
    assert!(dry_run.plan.integrity_ok);
    assert!(!migrate_dir.exists(), "dry-run must not create target dir");

    let applied = execute_migration(&MigrationOptions {
        source: lib_dir.clone(),
        target: migrate_dir.clone(),
        apply: true,
        readalong_dir: None,
        rollback_dir: None,
    })
    .await
    .expect("migration apply");
    assert!(applied.applied);
    assert_eq!(applied.target_book_count, Some(1));
    assert!(applied.verified_files > 0);

    let source_after = snapshot_tree(&lib_dir);
    assert_eq!(source_before, source_after, "migration must never mutate source library");
    eprintln!(
        "[PASS] Stage 6: calibre-migrate-rs dry-run + apply (verified_files={}, source untouched)",
        applied.verified_files
    );
}
