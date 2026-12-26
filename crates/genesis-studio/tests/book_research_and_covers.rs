#![deny(warnings)]

use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use genesis_studio::{
    AiCoverStudio, BookMetadataSnapshot, BookResearchBackend, CoverArtBrief,
    CoverGenBackendChoice, CoverGenConfig, CoverGenRequest, CoverGenerator, CoverStylePreset,
    DiffusionTransport, ExternalBookFacts, HttpDiffusionTransport, MetadataGapKind,
    MetadataLookupSource, OllamaBookResearcher, OllamaClient, OpenLibraryLookup,
    QWEN4_UNCENSORED_OLLAMA_TAG, ResearchApplySelection, StudioError, SvgCoverBackend,
    VramResidencyPolicy, detect_metadata_gaps, render_procedural_cover_jpeg, sanitize_svg,
};
use image::{ImageFormat, Rgb, RgbImage};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use voicebox_core::async_trait;

// ---------------------------------------------------------------------------
// Minimal offline HTTP mock server helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct CapturedRequest {
    method: String,
    path: String,
    body: String,
}

async fn spawn_http_server(
    handler: impl Fn(CapturedRequest) -> (u16, String) + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<CapturedRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_bg = Arc::clone(&captured);
    let handler = Arc::new(handler);

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let captured_req = Arc::clone(&captured_bg);
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let mut total = 0usize;
                let header_end = loop {
                    if total == buf.len() {
                        buf.resize(buf.len() * 2, 0);
                    }
                    let Ok(n) = socket.read(&mut buf[total..]).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    total += n;
                    if let Some(pos) = buf[..total].windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };

                let headers_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let mut lines = headers_str.split("\r\n");
                let request_line = lines.next().unwrap_or("");
                let mut parts = request_line.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let path = parts.next().unwrap_or("").to_string();

                let content_length = lines
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            v.trim().parse::<usize>().ok()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0);

                while total < header_end + content_length {
                    if total == buf.len() {
                        buf.resize(buf.len() + 65536, 0);
                    }
                    let Ok(n) = socket.read(&mut buf[total..]).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    total += n;
                }

                let body_end = (header_end + content_length).min(total);
                let body = String::from_utf8_lossy(&buf[header_end..body_end]).to_string();
                let req = CapturedRequest { method, path, body };
                captured_req.lock().unwrap().push(req.clone());

                let (status, resp_body) = handler(req);
                let reason = match status {
                    200 => "OK",
                    404 => "Not Found",
                    500 => "Internal Server Error",
                    _ => "Status",
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });

    (format!("http://{addr}"), captured)
}

fn make_test_png_b64(width: u32, height: u32) -> String {
    let mut img = RgbImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            img.put_pixel(
                x,
                y,
                Rgb([
                    ((x * 255) / width.max(1)) as u8,
                    ((y * 255) / height.max(1)) as u8,
                    128,
                ]),
            );
        }
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    img.write_to(&mut bytes, ImageFormat::Png).expect("encode png");
    BASE64_STD.encode(bytes.into_inner())
}

// ---------------------------------------------------------------------------
// Gap detection tests
// ---------------------------------------------------------------------------

#[test]
fn gap_detection_complete_vs_sparse_book() {
    let complete = BookMetadataSnapshot {
        id: 42,
        title: "Dune".to_string(),
        authors: vec!["Frank Herbert".to_string()],
        series: Some("Dune Chronicles".to_string()),
        series_index: Some(1.0),
        publisher: Some("Chilton Books".to_string()),
        pub_year: Some(1965),
        isbn: Some("9780441172719".to_string()),
        language: Some("en".to_string()),
        synopsis: Some(
            "A noble house is sent to steward the desert planet Arrakis, the sole source of the spice melange in a sprawling feudal galactic empire."
                .to_string(),
        ),
        tags: vec!["science fiction".to_string(), "space opera".to_string()],
        has_cover: true,
        excerpt: None,
    };

    let complete_report = detect_metadata_gaps(&complete);
    assert_eq!(complete_report.book_id, 42);
    assert!(complete_report.gaps.is_empty());
    assert!((complete_report.completeness_score - 1.0).abs() < f32::EPSILON);

    let sparse = BookMetadataSnapshot {
        id: 7,
        title: "Untitled Draft".to_string(),
        authors: vec![],
        series: None,
        series_index: None,
        publisher: None,
        pub_year: None,
        isbn: Some("   ".to_string()),
        language: None,
        synopsis: Some("TBD".to_string()),
        tags: vec![],
        has_cover: false,
        excerpt: None,
    };

    let sparse_report = detect_metadata_gaps(&sparse);
    assert_eq!(sparse_report.book_id, 7);
    assert_eq!(sparse_report.gaps.len(), 7);
    assert!(sparse_report.gaps.contains(&MetadataGapKind::MissingSynopsis));
    assert!(sparse_report.gaps.contains(&MetadataGapKind::MissingTags));
    assert!(sparse_report.gaps.contains(&MetadataGapKind::MissingSeries));
    assert!(
        sparse_report
            .gaps
            .contains(&MetadataGapKind::MissingPublisherOrYear)
    );
    assert!(sparse_report.gaps.contains(&MetadataGapKind::MissingIsbn));
    assert!(sparse_report.gaps.contains(&MetadataGapKind::MissingCover));
    assert!(
        sparse_report
            .gaps
            .contains(&MetadataGapKind::MissingLiteraryContext)
    );
    assert!(sparse_report.completeness_score <= 0.001);

    let sel = ResearchApplySelection::for_gaps(&sparse_report);
    assert!(sel.synopsis && sel.tags && sel.series && sel.publisher && sel.pub_year && sel.isbn);
    assert!(!sel.overwrite_existing);
}

// ---------------------------------------------------------------------------
// OllamaBookResearcher + OpenLibraryLookup tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ollama_book_researcher_uses_qwen4_bucketed_ctx_schema_grounding_and_clamping() {
    let llm_payload = json!({
        "title": "The Left Hand of Darkness",
        "authors": ["Ursula K. Le Guin"],
        "series": "Hainish Cycle",
        "series_index": 4.0,
        "pub_year": 1969,
        "publisher": "Ace Books",
        "isbn_candidates": ["9780441478125", "9780441478125"],
        "language": "en",
        "synopsis": "An envoy from the Ekumen travels to the icy world of Gethen to persuade its nations to join an interstellar coalition.",
        "tags": ["Science Fiction", "science fiction", "Anthropology"],
        "genres": ["Science Fiction"],
        "themes": ["diplomacy", "identity", "survival"],
        "key_characters": [
            {
                "name": "Genly Ai",
                "role": "Envoy",
                "brief_description": "A solitary Terran diplomat trying to understand Gethenian politics."
            }
        ],
        "literary_context": "A landmark Hugo and Nebula Award-winning novel of speculative anthropology.",
        "related_books": [
            {
                "title": "The Dispossessed",
                "author": "Ursula K. Le Guin",
                "reason": "Shares philosophical depth and Ekumen themes."
            }
        ],
        "cover_art_brief": {
            "visual_prompt": "Two lone silhouettes crossing a vast glacial ridge under twin pale moons",
            "negative_prompt": "text, watermark, neon clutter",
            "art_style": "painterly editorial jacket",
            "palette_hex": ["#1b2a4a", "abc", "not-a-color", "#e8eef5", "#1B2A4A"],
            "composition": "sweeping vertical expanse with high sky margin for title",
            "focal_motif": "icy pass framed by aurora",
            "typography_style": "tall literary serif"
        },
        "confidence": {
            "title": 1.4,
            "synopsis": -0.2,
            "pub_year": 0.96
        }
    });

    let (base_url, captured) = spawn_http_server(move |_req| {
        let resp = json!({
            "message": {
                "content": llm_payload.to_string()
            }
        });
        (200, resp.to_string())
    })
    .await;

    let client = OllamaClient::new(&base_url, std::time::Duration::from_secs(10)).expect("client");
    let researcher = OllamaBookResearcher::new(client).with_policy(VramResidencyPolicy::KeepWarm {
        keep_alive_secs: 900,
    });

    let snapshot = BookMetadataSnapshot {
        id: 99,
        title: "The Left Hand of Darkness".to_string(),
        authors: vec!["Ursula K. Le Guin".to_string()],
        has_cover: false,
        excerpt: Some("I'll make my report as if I told a story.".to_string()),
        ..Default::default()
    };
    let external = ExternalBookFacts {
        source: "open_library".to_string(),
        publisher: Some("Ace Books".to_string()),
        pub_year: Some(1969),
        isbn: Some("9780441478125".to_string()),
        subjects: vec!["Science fiction".to_string(), "Winter".to_string()],
        source_url: Some("https://openlibrary.org/works/OL59863W".to_string()),
        ..Default::default()
    };

    let result = researcher
        .research(&snapshot, Some(&external))
        .await
        .expect("research ok");

    // Verify outbound HTTP request contract.
    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].method, "POST");
    assert_eq!(reqs[0].path, "/api/chat");

    let sent: Value = serde_json::from_str(&reqs[0].body).expect("sent json");
    assert_eq!(sent["model"].as_str(), Some(QWEN4_UNCENSORED_OLLAMA_TAG));
    assert_eq!(sent["keep_alive"].as_str(), Some("15m"));
    let num_ctx = sent["options"]["num_ctx"].as_u64().expect("num_ctx");
    assert!(
        [4096, 8192, 16384].contains(&num_ctx),
        "expected bucketed num_ctx, got {num_ctx}"
    );
    assert_eq!(sent["format"]["type"].as_str(), Some("object"));
    assert!(sent["format"]["properties"]["cover_art_brief"].is_object());

    let user_msg = sent["messages"][1]["content"].as_str().expect("user msg");
    assert!(user_msg.contains("open_library"));
    assert!(user_msg.contains("Ace Books"));
    assert!(user_msg.contains("I'll make my report as if I told a story."));

    let sys_msg = sent["messages"][0]["content"].as_str().expect("sys msg");
    assert!(sys_msg.to_ascii_lowercase().contains("spoiler-free"));

    // Verify clamping, dedup, palette sanitization, and provenance.
    assert_eq!(result.model_used, QWEN4_UNCENSORED_OLLAMA_TAG);
    assert_eq!(result.confidence.get("title").copied(), Some(1.0));
    assert_eq!(result.confidence.get("synopsis").copied(), Some(0.0));
    assert_eq!(result.confidence.get("pub_year").copied(), Some(0.96));
    assert_eq!(result.isbn_candidates, vec!["9780441478125"]);
    assert_eq!(result.tags, vec!["Science Fiction", "Anthropology"]);
    assert_eq!(
        result.cover_art_brief.palette_hex,
        vec!["#1B2A4A", "#AABBCC", "#E8EEF5"]
    );
    assert_eq!(
        result.provenance.get("publisher").map(|p| p.source.as_str()),
        Some("open_library")
    );
    assert_eq!(
        result
            .provenance
            .get("cover_art_brief")
            .map(|p| p.source.as_str()),
        Some("llm_research")
    );
}

#[tokio::test]
async fn open_library_lookup_parses_mock_and_handles_offline_gracefully() {
    let (ol_url, _) = spawn_http_server(|req| {
        if req.path.starts_with("/api/books") {
            let body = json!({
                "ISBN:9780441172719": {
                    "title": "Dune",
                    "authors": [{"name": "Frank Herbert"}],
                    "publishers": [{"name": "Chilton"}],
                    "publish_date": "August 1965",
                    "subjects": [{"name": "Science fiction"}],
                    "url": "https://openlibrary.org/books/OL1M"
                }
            });
            (200, body.to_string())
        } else {
            (404, "{}".to_string())
        }
    })
    .await;

    let lookup = OpenLibraryLookup::new(&ol_url, std::time::Duration::from_secs(5)).expect("ol");
    let snap = BookMetadataSnapshot {
        id: 1,
        title: "Dune".to_string(),
        isbn: Some("978-0-441-17271-9".to_string()),
        ..Default::default()
    };
    let facts = lookup.lookup(&snap).await.expect("lookup").expect("facts");
    assert_eq!(facts.title.as_deref(), Some("Dune"));
    assert_eq!(facts.publisher.as_deref(), Some("Chilton"));
    assert_eq!(facts.pub_year, Some(1965));

    // Unreachable endpoint should return Ok(None) cleanly.
    let offline =
        OpenLibraryLookup::new("http://127.0.0.1:1", std::time::Duration::from_millis(200))
            .expect("offline client");
    assert!(offline.lookup(&snap).await.expect("graceful").is_none());
}

// ---------------------------------------------------------------------------
// SVG sanitizer tests
// ---------------------------------------------------------------------------

#[test]
fn sanitize_svg_strips_active_threats_and_preserves_vector_elements() {
    let dirty = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 600 900">
        <!-- suspicious comment -->
        <defs>
            <linearGradient id="sky" x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" stop-color="#112233"/>
                <stop offset="100%" stop-color="#445566"/>
            </linearGradient>
        </defs>
        <script type="text/javascript">alert('xss')</script>
        <foreignObject width="200" height="100"><div>evil</div></foreignObject>
        <rect width="600" height="900" fill="url(#sky)" onclick="alert(1)" ONLOAD=steal()/>
        <circle cx="300" cy="400" r="90" fill="#caa544" style="fill:url(https://evil.example/a);stroke:url(#sky)"/>
        <a href="javascript:alert(2)"><text x="300" y="160" text-anchor="middle">Title</text></a>
        <image xlink:href="https://evil.example/tracker.png" href="http://evil.example/x.png" width="10" height="10"/>
        <use href="#sky"/>
    </svg>"##;

    let clean = sanitize_svg(dirty);
    let lower = clean.to_ascii_lowercase();

    assert!(!lower.contains("<script"));
    assert!(!lower.contains("alert("));
    assert!(!lower.contains("<foreignobject"));
    assert!(!lower.contains("onclick"));
    assert!(!lower.contains("onload="));
    assert!(!lower.contains("javascript:"));
    assert!(!lower.contains("https://evil.example"));
    assert!(!lower.contains("http://evil.example"));
    assert!(!lower.contains("<!--"));

    assert!(clean.contains("<svg"));
    assert!(clean.contains("<defs>"));
    assert!(clean.contains("<linearGradient"));
    assert!(clean.contains("<rect"));
    assert!(clean.contains("<circle"));
    assert!(clean.contains("<text"));
    assert!(clean.contains("url(#sky)"));
    assert!(clean.contains("href=\"#sky\""));
}

// ---------------------------------------------------------------------------
// AiCoverStudio tests (Procedural, LlmSvg, LocalDiffusion, Auto fallback)
// ---------------------------------------------------------------------------

fn sample_cover_request(backend: CoverGenBackendChoice, style: CoverStylePreset) -> CoverGenRequest {
    CoverGenRequest {
        title: "Solaris".to_string(),
        author: "Stanislaw Lem".to_string(),
        series: None,
        brief: CoverArtBrief {
            visual_prompt: "Minimal ocean planet shrouded in golden mist".to_string(),
            negative_prompt: "watermark, text".to_string(),
            art_style: "editorial".to_string(),
            palette_hex: vec!["#10253A".to_string(), "#2D5A7B".to_string(), "#E6D8B8".to_string(), "#D4A14A".to_string()],
            composition: "centered orb".to_string(),
            focal_motif: "living sea".to_string(),
            typography_style: "serif".to_string(),
        },
        style,
        count: 1,
        seed: Some(12345),
        config: CoverGenConfig {
            backend,
            endpoint_url: None,
            model_id: None,
            width: 600,
            height: 900,
            steps: 12,
            overlay_typography: true,
        },
    }
}

#[tokio::test]
async fn procedural_cover_outputs_valid_600x900_jpeg_and_svg() {
    let studio = AiCoverStudio::procedural_only();
    for &style in CoverStylePreset::ALL {
        let req = sample_cover_request(CoverGenBackendChoice::Procedural, style);
        let cands = studio.generate_covers(&req).await.expect("procedural");
        assert_eq!(cands.len(), 1);
        let c = &cands[0];
        assert_eq!(c.backend_used, CoverGenBackendChoice::Procedural);
        assert_eq!(c.mime_type, "image/jpeg");
        assert_eq!(c.width, 600);
        assert_eq!(c.height, 900);
        assert!(!c.alt_text.is_empty(), "alt_text must be populated");
        assert!(c.alt_text.contains("Solaris"), "alt_text missing title: {}", c.alt_text);
        assert!(c.alt_text.contains("Stanislaw Lem"), "alt_text missing author: {}", c.alt_text);
        assert!(
            c.alt_text.contains(style.display_name()),
            "alt_text missing style name: {}",
            c.alt_text
        );
        assert!(c.alt_text.contains("living sea"), "alt_text missing motif: {}", c.alt_text);
        assert!(c.alt_text.contains("palette"), "alt_text missing palette description: {}", c.alt_text);

        let svg = c.svg_source.as_deref().expect("svg source");
        assert!(svg.contains("<svg") && svg.contains("Solaris"));

        let b64 = c.image_bytes_base64.as_deref().expect("jpeg b64");
        let bytes = BASE64_STD.decode(b64).expect("decode b64");
        assert_eq!(&bytes[..3], &[0xFF, 0xD8, 0xFF], "must have JPEG magic bytes");
        let decoded = image::load_from_memory(&bytes).expect("decode jpeg");
        assert_eq!(decoded.width(), 600);
        assert_eq!(decoded.height(), 900);
    }

    // Direct helper determinism check.
    let req = sample_cover_request(
        CoverGenBackendChoice::Procedural,
        CoverStylePreset::ClassicEditorial,
    );
    let a = render_procedural_cover_jpeg(&req, 99).expect("a");
    let b = render_procedural_cover_jpeg(&req, 99).expect("b");
    assert_eq!(a, b);
}

struct MockSvgBackend {
    svg: String,
}

#[async_trait]
impl SvgCoverBackend for MockSvgBackend {
    async fn generate_svg(
        &self,
        _req: &CoverGenRequest,
        _prompt: &str,
        _idx: u8,
        _seed: u64,
    ) -> Result<String, StudioError> {
        Ok(self.svg.clone())
    }
}

#[tokio::test]
async fn llm_svg_backend_sanitizes_svg_and_returns_valid_jpeg_raster() {
    let mock_svg = Arc::new(MockSvgBackend {
        svg: r##"<svg viewBox="0 0 600 900"><script>boom()</script><rect width="600" height="900" fill="#102030" onclick="x()"/><circle cx="300" cy="450" r="120" fill="#d4a14a"/></svg>"##.to_string(),
    });
    let studio = AiCoverStudio::new(None, Some(mock_svg));
    let req = sample_cover_request(CoverGenBackendChoice::LlmSvg, CoverStylePreset::ArtDeco);
    let cands = studio.generate_covers(&req).await.expect("llm svg");
    let c = &cands[0];
    assert_eq!(c.backend_used, CoverGenBackendChoice::LlmSvg);
    assert!(
        c.alt_text.contains("Solaris")
            && c.alt_text.contains("Stanislaw Lem")
            && c.alt_text.contains("Art Deco")
            && c.alt_text.contains("living sea"),
        "unexpected llm_svg alt_text: {}",
        c.alt_text
    );
    let svg = c.svg_source.as_deref().expect("svg");
    assert!(!svg.to_ascii_lowercase().contains("<script"));
    assert!(!svg.to_ascii_lowercase().contains("onclick"));
    assert!(svg.contains("<circle"));

    let jpeg = BASE64_STD
        .decode(c.image_bytes_base64.as_deref().expect("jpeg"))
        .expect("b64");
    assert_eq!(&jpeg[..3], &[0xFF, 0xD8, 0xFF]);
    let decoded = image::load_from_memory(&jpeg).expect("decode jpeg");
    assert_eq!(decoded.width(), 600);
    assert_eq!(decoded.height(), 900);
}

#[tokio::test]
async fn local_diffusion_supports_openai_and_a1111_and_resizes_to_600x900_jpeg() {
    let png_b64 = make_test_png_b64(256, 256);

    let png_openai = png_b64.clone();
    let (openai_url, openai_reqs) = spawn_http_server(move |req| {
        if req.path == "/v1/images/generations" {
            let body = json!({
                "data": [{ "b64_json": png_openai }]
            });
            (200, body.to_string())
        } else {
            (404, "{}".to_string())
        }
    })
    .await;

    let png_a1111 = png_b64;
    let (a1111_url, a1111_reqs) = spawn_http_server(move |req| {
        if req.path == "/sdapi/v1/txt2img" {
            let body = json!({
                "images": [png_a1111]
            });
            (200, body.to_string())
        } else {
            (404, "{}".to_string())
        }
    })
    .await;

    let transport = Arc::new(HttpDiffusionTransport::default_client().expect("transport"));
    let studio = AiCoverStudio::new(Some(transport), None);

    // 1. OpenAI endpoint
    let mut req_openai = sample_cover_request(
        CoverGenBackendChoice::LocalDiffusion,
        CoverStylePreset::EpicFantasySciFi,
    );
    req_openai.config.endpoint_url = Some(openai_url);
    req_openai.config.model_id = Some("flux-local".to_string());
    let c1 = studio
        .generate_covers(&req_openai)
        .await
        .expect("openai diffusion")
        .pop()
        .unwrap();
    assert_eq!(c1.backend_used, CoverGenBackendChoice::LocalDiffusion);
    assert!(
        c1.alt_text.contains("Solaris")
            && c1.alt_text.contains("Stanislaw Lem")
            && c1.alt_text.contains("Epic Fantasy & Sci-Fi")
            && c1.alt_text.contains("living sea"),
        "unexpected diffusion alt_text: {}",
        c1.alt_text
    );
    let b1 = BASE64_STD
        .decode(c1.image_bytes_base64.as_deref().unwrap())
        .unwrap();
    assert_eq!(&b1[..3], &[0xFF, 0xD8, 0xFF]);
    let img1 = image::load_from_memory(&b1).unwrap();
    assert_eq!((img1.width(), img1.height()), (600, 900));
    assert_eq!(openai_reqs.lock().unwrap()[0].path, "/v1/images/generations");

    // 2. A1111 fallback endpoint (base URL returns 404 for OpenAI path, 200 for txt2img)
    let mut req_a1111 = sample_cover_request(
        CoverGenBackendChoice::LocalDiffusion,
        CoverStylePreset::PaintedIllustration,
    );
    req_a1111.config.endpoint_url = Some(a1111_url);
    let c2 = studio
        .generate_covers(&req_a1111)
        .await
        .expect("a1111 diffusion")
        .pop()
        .unwrap();
    assert_eq!(c2.backend_used, CoverGenBackendChoice::LocalDiffusion);
    let b2 = BASE64_STD
        .decode(c2.image_bytes_base64.as_deref().unwrap())
        .unwrap();
    assert_eq!(&b2[..3], &[0xFF, 0xD8, 0xFF]);
    let img2 = image::load_from_memory(&b2).unwrap();
    assert_eq!((img2.width(), img2.height()), (600, 900));
    assert!(
        a1111_reqs
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.path == "/sdapi/v1/txt2img")
    );
}

struct FailingDiffusion;

#[async_trait]
impl DiffusionTransport for FailingDiffusion {
    async fn generate(
        &self,
        _endpoint_url: &str,
        _model_id: Option<&str>,
        _prompt: &str,
        _negative_prompt: &str,
        _width: u32,
        _height: u32,
        _steps: u32,
        _seed: u64,
    ) -> Result<Vec<u8>, StudioError> {
        Err(StudioError::Synthesis("diffusion offline".to_string()))
    }
}

struct FailingSvg;

#[async_trait]
impl SvgCoverBackend for FailingSvg {
    async fn generate_svg(
        &self,
        _req: &CoverGenRequest,
        _prompt: &str,
        _idx: u8,
        _seed: u64,
    ) -> Result<String, StudioError> {
        Err(StudioError::Synthesis("ollama offline".to_string()))
    }
}

#[tokio::test]
async fn auto_mode_falls_back_diffusion_to_svg_to_procedural_and_clamps_count() {
    // Diffusion fails -> falls back to LlmSvg
    let studio_svg = AiCoverStudio::new(
        Some(Arc::new(FailingDiffusion)),
        Some(Arc::new(MockSvgBackend {
            svg: "<svg viewBox=\"0 0 600 900\"><rect width=\"600\" height=\"900\" fill=\"#223344\"/></svg>".to_string(),
        })),
    );
    let mut req = sample_cover_request(
        CoverGenBackendChoice::Auto,
        CoverStylePreset::MinimalistSwiss,
    );
    req.config.endpoint_url = Some("http://127.0.0.1:1".to_string());
    req.count = 9; // should clamp to 4
    let cands = studio_svg.generate_covers(&req).await.expect("auto svg fallback");
    assert_eq!(cands.len(), 4);
    assert!(cands.iter().all(|c| c.backend_used == CoverGenBackendChoice::LlmSvg));

    // Both diffusion and SVG fail -> falls back to Procedural
    let studio_proc = AiCoverStudio::new(
        Some(Arc::new(FailingDiffusion)),
        Some(Arc::new(FailingSvg)),
    );
    req.count = 0; // should clamp to 1
    let cands_proc = studio_proc
        .generate_covers(&req)
        .await
        .expect("auto procedural fallback");
    assert_eq!(cands_proc.len(), 1);
    assert_eq!(cands_proc[0].backend_used, CoverGenBackendChoice::Procedural);
    let jpeg = BASE64_STD
        .decode(cands_proc[0].image_bytes_base64.as_deref().unwrap())
        .unwrap();
    assert_eq!(&jpeg[..3], &[0xFF, 0xD8, 0xFF]);
}
