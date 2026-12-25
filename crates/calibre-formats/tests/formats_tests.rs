//! Offline synthetic-fixture integration tests for `calibre-formats`.

use std::io::{Cursor, Write};

use calibre_formats::formats::mobi::palmdoc_compress;
use calibre_formats::math_speech::{render, script_matches, transcript_matches};
use calibre_formats::{
    Block, BlockKind, BookFormat, Chapter, ChapterMarker, CoverageStatus, Document, FormatError,
    OcrHook, OcrRegion, ReadAlongBundle, ReadAlongInterval, ReadAlongPassage, ReadAlongPassageKind,
    check_block_coverage, check_spans, detect_format, escape_ffmetadata, parse_bytes, passages,
    quotation_spans, write_epub_bytes, write_ffmetadata, write_readalong_json, write_text,
};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn build_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut z = ZipWriter::new(&mut cursor);
        for &(name, data, stored) in entries {
            let opts = SimpleFileOptions::default().compression_method(if stored {
                CompressionMethod::Stored
            } else {
                CompressionMethod::Deflated
            });
            z.start_file(name, opts).expect("start zip entry");
            z.write_all(data).expect("write zip entry");
        }
        z.finish().expect("finish zip");
    }
    cursor.into_inner()
}

fn build_synthetic_epub3(xhtml_body: &str) -> Vec<u8> {
    let container = br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
        <rootfiles><rootfile full-path="OEBPS/book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;
    let opf = br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
        <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
            <dc:identifier id="id">urn:test:epub3</dc:identifier>
            <dc:title>Motion</dc:title>
            <dc:creator>Isaac Newton</dc:creator>
            <dc:language>en</dc:language>
        </metadata>
        <manifest>
            <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
            <item id="ch1" href="motion.xhtml" media-type="application/xhtml+xml" properties="mathml"/>
            <item id="extra" href="extra.xhtml" media-type="application/xhtml+xml"/>
            <item id="scan" href="scan.xhtml" media-type="application/xhtml+xml"/>
            <item id="blank" href="blank.xhtml" media-type="application/xhtml+xml"/>
            <item id="ornament" href="ornament.xhtml" media-type="application/xhtml+xml"/>
        </manifest>
        <spine>
            <itemref idref="nav"/>
            <itemref idref="ch1"/>
            <itemref idref="scan"/>
            <itemref idref="extra" linear="no"/>
            <itemref idref="ornament"/>
            <itemref idref="blank"/>
            <itemref idref="missing_item"/>
        </spine></package>"#;
    let nav = br#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
        <body><nav epub:type="toc"><ol><li><a href="motion.xhtml">Chapter One</a></li></ol></nav></body></html>"#;
    let xhtml = format!(
        r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Motion</title></head><body>{xhtml_body}</body></html>"#
    );
    build_zip(&[
        ("mimetype", b"application/epub+zip", true),
        ("META-INF/container.xml", container, false),
        ("OEBPS/book.opf", opf, false),
        ("OEBPS/nav.xhtml", nav, false),
        ("OEBPS/motion.xhtml", xhtml.as_bytes(), false),
        ("OEBPS/extra.xhtml", b"<html><body><p>Appendix.</p></body></html>", false),
        ("OEBPS/scan.xhtml", b"<html><body><h1>Scan</h1><img src=\"page.png\" alt=\"\"/></body></html>", false),
        ("OEBPS/ornament.xhtml", b"<html><body><img src=\"swirl.png\" role=\"presentation\"/></body></html>", false),
        ("OEBPS/blank.xhtml", b"<html><body/></html>", false),
    ])
}

#[test]
fn epub3_parses_mathml_toc_and_inventory() {
    let body = r##"<h1 id="motion">Motion</h1>
        <p id="force">For <math xmlns="http://www.w3.org/1998/Math/MathML">
        <semantics><mrow><mi>F</mi><mo>=</mo><mi>m</mi><mo>×</mo><mi>a</mi></mrow>
        <annotation encoding="application/x-tex">F=ma</annotation></semantics></math>, see <a href="#fn1">1</a>.</p>
        <aside id="fn1" role="doc-footnote"><p>Use SI.</p></aside>"##;
    let bytes = build_synthetic_epub3(body);
    assert_eq!(detect_format(None, &bytes), Some(BookFormat::Epub));

    let doc = parse_bytes(&bytes, BookFormat::Epub, "motion.epub", None).expect("parse epub3");
    assert_eq!(doc.title, "Motion");
    assert_eq!(doc.authors, vec!["Isaac Newton"]);
    assert_eq!(doc.chapters[0].title, "Chapter One");

    let statuses: Vec<CoverageStatus> = doc.inventory.iter().map(|i| i.status).collect();
    assert_eq!(
        statuses,
        vec![
            CoverageStatus::Excluded,   // nav
            CoverageStatus::Readable,   // motion.xhtml
            CoverageStatus::Unresolved, // scan.xhtml image-only
            CoverageStatus::Excluded,   // extra nonlinear
            CoverageStatus::Excluded,   // ornament presentation img
            CoverageStatus::Blank,      // blank.xhtml
            CoverageStatus::Unresolved, // missing_item
        ]
    );

    let blocks = doc.all_blocks();
    let eq = blocks
        .iter()
        .find(|b| b.kind == BlockKind::Equation)
        .expect("equation block");
    assert_eq!(eq.location, "OEBPS/motion.xhtml#force");
    assert_eq!(eq.tex, "F=ma");
    assert!(eq.warning.is_empty());

    let reading = render(eq, "");
    assert_eq!(reading.text, "capital f equals m times a");
    assert!(script_matches(eq, &reading.text, ""));
    assert!(transcript_matches(&reading.text, "Capital F equals M times A."));
    assert!(!script_matches(eq, "capital f equals m plus a", ""));

    // Verify note & reference blocks survived.
    assert!(blocks.iter().any(|b| b.kind == BlockKind::Reference && b.href == "#fn1"));
    assert!(blocks.iter().any(|b| b.kind == BlockKind::Note && b.text == "Use SI."));

    // Verify chapter spans match exact UTF-8 and UTF-16 offsets.
    let parts = passages(&doc.chapters);
    for (idx, ch) in doc.chapters.iter().enumerate() {
        let ch_prefix = format!("{}.", idx + 1);
        let ch_parts: Vec<_> = parts
            .iter()
            .filter(|p| p.id.starts_with(&ch_prefix))
            .cloned()
            .collect();
        check_spans(&ch.text, &ch_parts, &ch.title).expect("valid spans");
    }
}

#[test]
fn epub2_ncx_and_encryption_detection() {
    let container = br#"<container version="1.0"><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#;
    let opf = br#"<package version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
        <dc:title>NCX Book</dc:title><dc:language>en</dc:language></metadata>
        <manifest>
            <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
            <item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/>
        </manifest>
        <spine toc="ncx"><itemref idref="c1"/></spine></package>"#;
    let ncx = br#"<ncx><navMap><navPoint id="n1"><navLabel><text>First Chapter</text></navLabel>
        <content src="c1.xhtml"/></navPoint></navMap></ncx>"#;
    let c1 = br#"<html><body><p>Hello world &amp; &mdash; done.</p></body></html>"#;

    let epub = build_zip(&[
        ("mimetype", b"application/epub+zip", true),
        ("META-INF/container.xml", container, false),
        ("book.opf", opf, false),
        ("toc.ncx", ncx, false),
        ("c1.xhtml", c1, false),
    ]);
    let doc = parse_bytes(&epub, BookFormat::Epub, "ncx.epub", None).expect("parse epub2");
    assert_eq!(doc.chapters[0].title, "First Chapter");
    assert!(doc.chapters[0].text.contains("Hello world & — done."));

    // Encrypted content must return EncryptedOrDrm.
    let enc_xml = br#"<encryption><EncryptedData><CipherData><CipherReference URI="c1.xhtml"/></CipherData></EncryptedData></encryption>"#;
    let drm_epub = build_zip(&[
        ("mimetype", b"application/epub+zip", true),
        ("META-INF/container.xml", container, false),
        ("META-INF/encryption.xml", enc_xml, false),
        ("book.opf", opf, false),
        ("c1.xhtml", c1, false),
    ]);
    assert!(matches!(
        parse_bytes(&drm_epub, BookFormat::Epub, "drm.epub", None),
        Err(FormatError::EncryptedOrDrm(_))
    ));
}

#[test]
fn epub3_writer_round_trips_cleanly() {
    let mut b1 = Block::new("c1:1", BlockKind::Heading, "c1#h1", "Act I");
    b1.separator = "\n\n".into();
    let mut b2 = Block::new("c1:2", BlockKind::Paragraph, "c1#p1", "“Hold fast,” said Alice 😀.");
    b2.separator = "\n\n".into();
    let mut b3 = Block::new("c1:3", BlockKind::Equation, "c1#eq1", "x+1");
    b3.mathml = r#"<math xmlns="http://www.w3.org/1998/Math/MathML"><mrow><mi>x</mi><mo>+</mo><mn>1</mn></mrow></math>"#.into();
    b3.separator = "\n\n".into();

    let mut doc = Document::new("Roundtrip", "EPUB", vec![Chapter::from_blocks("Act I", vec![b1, b2, b3])]);
    doc.authors.push("Tester".into());
    doc.identifier = "urn:uuid:roundtrip-1".into();

    let epub_bytes = write_epub_bytes(&doc).expect("write epub3");
    let reparsed = parse_bytes(&epub_bytes, BookFormat::Epub, "rt.epub", None).expect("reparse epub3");
    assert_eq!(reparsed.title, "Roundtrip");
    assert_eq!(reparsed.authors, vec!["Tester"]);
    assert_eq!(reparsed.chapters[0].title, "Act I");
    assert!(reparsed.chapters[0].text.contains("Alice 😀."));

    let eq = reparsed
        .all_blocks()
        .into_iter()
        .find(|b| b.kind == BlockKind::Equation)
        .expect("roundtripped eq");
    assert_eq!(render(eq, "").text, "x plus 1");

    // Check plain TXT writer too.
    let txt = write_text(&reparsed);
    assert!(txt.contains("Roundtrip"));
    assert!(txt.contains("Alice 😀."));
}

#[test]
fn html_prices_runaway_tex_and_unstructured_notation() {
    let prices = "Item A-1. Pay $10–$25, $15-$20 or $1,000.50/$2,000, then $5 and $6.";
    let prose = "This sentence must remain in the reading. ".repeat(70);
    let html = format!(
        r##"<html><body>
            <p>{prices} Compare $x^2$, $2x+3$ and $5$.</p>
            <p>$10. {prose}End.$15 and $y$.</p>
            <p id="energy">Recall <i>E</i> = mc<sup>2</sup> in vacuum.</p>
            <p>Read <a href="#n"><sup>1</sup></a> on the 21<sup>st</sup>.</p>
            <script>ignored()</script>
            <script type="math/tex">\frac{{1}}{{2}}</script>
        </body></html>"##
    );
    let doc = parse_bytes(html.as_bytes(), BookFormat::Html, "book.html", None).expect("parse html");
    let text = &doc.chapters[0].text;
    assert!(text.starts_with(prices));
    assert!(!text.contains("ignored"));
    assert!(text.contains("21st"));
    assert!(text.contains("in vacuum."));

    let tex_eqs: Vec<&str> = doc
        .all_blocks()
        .into_iter()
        .filter(|b| b.kind == BlockKind::Equation && !b.tex.is_empty())
        .map(|b| b.tex.as_str())
        .collect();
    assert_eq!(tex_eqs, vec!["x^2", "2x+3", "5", "y", r"\frac{1}{2}"]);

    assert!(
        doc.all_blocks()
            .iter()
            .any(|b| !b.warning.is_empty() && b.text.contains("<sup>2</sup>"))
    );
}

#[test]
fn txt_and_markdown_parsers() {
    let txt = b"Chapter 1\n\nFirst line\nof prose.\n\n***\n\nSecond scene.";
    let doc = parse_bytes(txt, BookFormat::Txt, "story.txt", None).expect("parse txt");
    assert_eq!(doc.chapters[0].title, "Chapter 1");
    assert!(doc.chapters[0].text.contains("First line of prose."));
    assert!(doc.chapters[0].text.contains("\n\n\nSecond scene."));

    let md = b"# Heading\n\nHello **world**.\n\n$$\n\\frac{a}{b}\n$$\n\n---\n\nAfter break.";
    let mdoc = parse_bytes(md, BookFormat::Markdown, "notes.md", None).expect("parse md");
    assert_eq!(mdoc.chapters[0].title, "Heading");
    assert!(mdoc.chapters[0].text.contains("Hello world."));
    let eq = mdoc
        .all_blocks()
        .into_iter()
        .find(|b| b.kind == BlockKind::Equation)
        .expect("md eq");
    assert_eq!(eq.tex, r"\frac{a}{b}");
    assert_eq!(render(eq, "").text, "start fraction a over b end fraction");
}

#[test]
fn docx_parser_extracts_headings_tables_notes_and_flags_omath() {
    let document_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
        <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                    xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
          <w:body>
            <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Intro</w:t></w:r></w:p>
            <w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Bold text.</w:t></w:r></w:p>
            <w:tbl>
              <w:tr><w:tc><w:p><w:r><w:t>Key</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Val</w:t></w:r></w:p></w:tc></w:tr>
            </w:tbl>
            <w:p><w:r><w:t>See </w:t></w:r><m:oMath><m:r><m:t>x=1</m:t></m:r></m:oMath></w:p>
          </w:body>
        </w:document>"#;
    let footnotes_xml = br#"<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
        <w:footnote w:id="1"><w:p><w:r><w:t>Check appendix.</w:t></w:r></w:p></w:footnote>
    </w:footnotes>"#;
    let core_xml = br#"<cp:coreProperties xmlns:dc="http://purl.org/dc/elements/1.1/">
        <dc:title>DocTitle</dc:title><dc:creator>Ada</dc:creator></cp:coreProperties>"#;

    let docx = build_zip(&[
        ("word/document.xml", document_xml, false),
        ("word/footnotes.xml", footnotes_xml, false),
        ("docProps/core.xml", core_xml, false),
    ]);
    assert_eq!(detect_format(None, &docx), Some(BookFormat::Docx));

    let doc = parse_bytes(&docx, BookFormat::Docx, "test.docx", None).expect("parse docx");
    assert_eq!(doc.title, "DocTitle");
    assert_eq!(doc.authors, vec!["Ada"]);
    let blocks = doc.all_blocks();
    assert!(blocks.iter().any(|b| b.kind == BlockKind::Heading && b.text == "Intro"));
    assert!(blocks.iter().any(|b| b.emphasis && b.text == "Bold text."));
    assert!(blocks.iter().any(|b| b.kind == BlockKind::Table && b.text == "Key | Val"));
    assert!(blocks.iter().any(|b| b.kind == BlockKind::Note && b.text == "Check appendix."));
    assert!(blocks.iter().any(|b| b.kind == BlockKind::Equation && !b.warning.is_empty()));

    // Corrupt DOCX returns clean error, never panics.
    assert!(matches!(
        parse_bytes(b"not a zip", BookFormat::Docx, "bad.docx", None),
        Err(FormatError::EncryptedOrDrm(_))
    ));
}

struct StubOcr;
impl OcrHook for StubOcr {
    fn recognize_page(&self, page_number: usize, _pdf_bytes: &[u8]) -> calibre_formats::Result<Vec<OcrRegion>> {
        Ok(vec![OcrRegion {
            text: format!("OCR text from page {page_number}"),
            bbox: Some([10.0, 20.0, 200.0, 40.0]),
            confidence: Some(0.95),
        }])
    }
}

fn build_synthetic_pdf(encrypted: bool) -> Vec<u8> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    let stream1 = b"BT /F1 12 Tf 72 700 Td (Hello ) Tj [(PDF) -200 (world!)] TJ ET\n";
    enc.write_all(stream1).expect("compress");
    let comp1 = enc.finish().expect("finish zlib");

    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");
    pdf.extend_from_slice(b"1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n");
    pdf.extend_from_slice(b"2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >> endobj\n");
    pdf.extend_from_slice(b"3 0 obj << /Type /Page /Parent 2 0 R /Contents 6 0 R >> endobj\n");
    pdf.extend_from_slice(b"4 0 obj << /Type /Page /Parent 2 0 R /Contents 7 0 R >> endobj\n");
    pdf.extend_from_slice(b"5 0 obj << /Type /Page /Parent 2 0 R /Contents 8 0 R >> endobj\n");
    // Page 1: compressed text
    pdf.extend_from_slice(
        format!("6 0 obj << /Length {} /Filter /FlateDecode >> stream\n", comp1.len()).as_bytes(),
    );
    pdf.extend_from_slice(&comp1);
    pdf.extend_from_slice(b"\nendstream endobj\n");
    // Page 2: blank (no ink, no text)
    pdf.extend_from_slice(b"7 0 obj << /Length 0 >> stream\n\nendstream endobj\n");
    // Page 3: drawing op with no text (scanned page)
    let stream3 = b"0 0 100 100 re f\n";
    pdf.extend_from_slice(format!("8 0 obj << /Length {} >> stream\n", stream3.len()).as_bytes());
    pdf.extend_from_slice(stream3);
    pdf.extend_from_slice(b"endstream endobj\n");
    if encrypted {
        pdf.extend_from_slice(b"9 0 obj << /Encrypt 10 0 R >> endobj\n");
    }
    pdf.extend_from_slice(b"%%EOF\n");
    pdf
}

#[test]
fn pdf_extracts_text_flags_unresolved_and_invokes_ocr_hook() {
    let pdf = build_synthetic_pdf(false);
    assert_eq!(detect_format(None, &pdf), Some(BookFormat::Pdf));

    // Without OCR hook: page 1 readable, page 2 blank, page 3 unresolved.
    let doc = parse_bytes(&pdf, BookFormat::Pdf, "sample.pdf", None).expect("parse pdf");
    let statuses: Vec<CoverageStatus> = doc.inventory.iter().map(|i| i.status).collect();
    assert_eq!(
        statuses,
        vec![
            CoverageStatus::Readable,
            CoverageStatus::Blank,
            CoverageStatus::Unresolved,
        ]
    );
    assert!(doc.chapters[0].text.contains("Hello PDF world!"));
    assert!(doc.notices.iter().any(|n| n.contains("page 3")));

    // With OCR hook: page 3 resolved via hook.
    let doc_ocr = parse_bytes(&pdf, BookFormat::Pdf, "sample.pdf", Some(&StubOcr)).expect("pdf ocr");
    assert_eq!(doc_ocr.inventory[2].status, CoverageStatus::Readable);
    assert!(doc_ocr.chapters[0].text.contains("OCR text from page 3"));

    // Encrypted PDF returns EncryptedOrDrm.
    let enc_pdf = build_synthetic_pdf(true);
    assert!(matches!(
        parse_bytes(&enc_pdf, BookFormat::Pdf, "enc.pdf", None),
        Err(FormatError::EncryptedOrDrm(_))
    ));
}

fn build_synthetic_mobi(compression: u16, encryption: u16, html: &str) -> Vec<u8> {
    let raw_text = html.as_bytes();
    let payload = match compression {
        2 => palmdoc_compress(raw_text),
        _ => raw_text.to_vec(),
    };

    // Build EXTH header with title (503) and author (100).
    let mut exth = Vec::new();
    exth.extend_from_slice(b"EXTH");
    let mut records = Vec::new();
    for (rtype, val) in [(503u32, "Mobi Title"), (100u32, "Herman Melville")] {
        let vb = val.as_bytes();
        records.extend_from_slice(&rtype.to_be_bytes());
        records.extend_from_slice(&((8 + vb.len()) as u32).to_be_bytes());
        records.extend_from_slice(vb);
    }
    exth.extend_from_slice(&((12 + records.len()) as u32).to_be_bytes());
    exth.extend_from_slice(&2u32.to_be_bytes());
    exth.extend_from_slice(&records);

    // Record 0: 16-byte PalmDOC + 232-byte MOBI header + EXTH.
    let mobi_len = 232u32;
    let mut rec0 = vec![0u8; 16 + mobi_len as usize];
    rec0[0..2].copy_from_slice(&compression.to_be_bytes());
    rec0[4..8].copy_from_slice(&(raw_text.len() as u32).to_be_bytes());
    rec0[8..10].copy_from_slice(&1u16.to_be_bytes()); // 1 text record
    rec0[12..14].copy_from_slice(&encryption.to_be_bytes());
    rec0[16..20].copy_from_slice(b"MOBI");
    rec0[20..24].copy_from_slice(&mobi_len.to_be_bytes());
    rec0[28..32].copy_from_slice(&65001u32.to_be_bytes()); // UTF-8
    rec0[16 + 112..16 + 116].copy_from_slice(&0x40u32.to_be_bytes()); // has EXTH
    rec0.extend_from_slice(&exth);

    let mut out = vec![0u8; 78];
    let name = b"SynthMobi";
    out[..name.len()].copy_from_slice(name);
    out[60..68].copy_from_slice(b"BOOKMOBI");
    out[76..78].copy_from_slice(&2u16.to_be_bytes()); // 2 records

    let rec0_off = (78 + 2 * 8) as u32;
    let rec1_off = rec0_off + rec0.len() as u32;
    out.extend_from_slice(&rec0_off.to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&rec1_off.to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 1]);
    out.extend_from_slice(&rec0);
    out.extend_from_slice(&payload);
    out
}

#[test]
fn mobi_lz77_drm_and_huff_cdic_fallback() {
    let html = "<html><body><h1>Whale</h1><p>Call me Ishmael.</p></body></html>";
    let mobi = build_synthetic_mobi(2, 0, html);
    assert_eq!(detect_format(None, &mobi), Some(BookFormat::Mobi));

    let doc = parse_bytes(&mobi, BookFormat::Mobi, "whale.mobi", None).expect("parse mobi");
    assert_eq!(doc.title, "Mobi Title");
    assert_eq!(doc.authors, vec!["Herman Melville"]);
    assert!(doc.chapters[0].text.contains("Call me Ishmael."));

    let drm = build_synthetic_mobi(2, 2, html);
    assert!(matches!(
        parse_bytes(&drm, BookFormat::Azw3, "drm.azw3", None),
        Err(FormatError::EncryptedOrDrm(_))
    ));

    let huff = build_synthetic_mobi(17480, 0, html);
    assert!(matches!(
        parse_bytes(&huff, BookFormat::Mobi, "huff.mobi", None),
        Err(FormatError::InvalidFormat(_))
    ));
}

#[test]
fn writers_ffmetadata_and_readalong_bundle() {
    assert_eq!(escape_ffmetadata("A=B;C#D\\E\nF"), "A\\=B\\;C\\#D\\\\E F");
    let ff = write_ffmetadata(
        "My=Book",
        "Jane;Doe",
        24000,
        &[
            ChapterMarker {
                start_frame: 0,
                end_frame: 24000,
                title: "One".into(),
            },
            ChapterMarker {
                start_frame: 24000,
                end_frame: 72000,
                title: "Two #2".into(),
            },
        ],
        true,
    )
    .expect("ffmetadata");
    assert!(ff.starts_with(";FFMETADATA1\n"));
    assert!(ff.contains("title=My\\=Book\n"));
    assert!(ff.contains("artist=Jane\\;Doe\n"));
    assert!(ff.contains("TIMEBASE=1/24000\n"));
    assert!(ff.contains("title=Two \\#2\n"));
    assert!(ff.contains("comment=Unchecked narration."));

    let bundle = ReadAlongBundle::build(
        "study",
        "deadbeef",
        vec![
            ReadAlongInterval {
                ms: 1000,
                passage: ReadAlongPassage {
                    keys: vec!["a".into()],
                    chapter: "One".into(),
                    text: "First.".into(),
                    kind: ReadAlongPassageKind::Source,
                    source_start: Some(0),
                    source_end: Some(6),
                    source_utf16_start: Some(0),
                    source_utf16_end: Some(6),
                },
            },
            ReadAlongInterval {
                ms: 500,
                passage: ReadAlongPassage {
                    keys: vec!["a".into()],
                    chapter: "One".into(),
                    text: "Note.".into(),
                    kind: ReadAlongPassageKind::Commentary,
                    source_start: None,
                    source_end: None,
                    source_utf16_start: None,
                    source_utf16_end: None,
                },
            },
        ],
    )
    .expect("bundle");
    assert_eq!(bundle.version, 1);
    assert_eq!(bundle.duration, 1500);
    assert_eq!(bundle.checksum.len(), 64);
    let json = write_readalong_json(&bundle).expect("json");
    assert!(json.contains("\"version\": 1"));

    // Orphan commentary must fail validation.
    assert!(ReadAlongBundle::build(
        "study",
        "deadbeef",
        vec![ReadAlongInterval {
            ms: 500,
            passage: ReadAlongPassage {
                keys: vec!["a".into()],
                chapter: "One".into(),
                text: "Orphan.".into(),
                kind: ReadAlongPassageKind::Commentary,
                source_start: None,
                source_end: None,
                source_utf16_start: None,
                source_utf16_end: None,
            },
        }],
    )
    .is_err());
}

#[test]
fn quote_splitter_and_malformed_inputs_never_panic() {
    let line = "“'Tis late,” said O’Brien, “don't touch the students' coats.”";
    let q = quotation_spans(line);
    assert_eq!(q.len(), 2);

    let b = Block::new("1", BlockKind::Paragraph, "p", "hi");
    let blocks = std::slice::from_ref(&b);
    assert!(check_block_coverage(blocks, blocks, "T").is_ok());

    // Zero panics on malformed/truncated inputs across every parser.
    let junk: &[u8] = &[0x00, 0xFF, 0x50, 0x4B, 0x03, 0x04, b'<', b'm', b'a', b't', b'h'];
    for fmt in [
        BookFormat::Epub,
        BookFormat::Txt,
        BookFormat::Markdown,
        BookFormat::Html,
        BookFormat::Docx,
        BookFormat::Pdf,
        BookFormat::Mobi,
        BookFormat::Azw3,
        BookFormat::Cbz,
        BookFormat::Fb2,
    ] {
        let _ = parse_bytes(junk, fmt, "junk", None);
    }
}

#[test]
fn cbz_parser_orders_pages_reads_comic_info_and_extracts_cover() {
    let comic_info = br#"<?xml version="1.0"?>
        <ComicInfo>
          <Title>Star Runners</Title>
          <Series>Galaxy</Series>
          <Number>3</Number>
          <Writer>Ada Lovelace, Grace Hopper</Writer>
          <Summary>An orbital rescue mission.</Summary>
          <LanguageISO>en</LanguageISO>
        </ComicInfo>"#;
    let fake_jpg = b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xff\xd9";
    let fake_png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR0123456789";

    let cbz = build_zip(&[
        ("ComicInfo.xml", comic_info, false),
        ("page10.png", fake_png, false),
        ("page2.jpg", fake_jpg, false),
    ]);
    assert_eq!(detect_format(None, &cbz), Some(BookFormat::Cbz));

    let doc = parse_bytes(&cbz, BookFormat::Cbz, "issue.cbz", None).expect("parse cbz");
    assert_eq!(doc.title, "Star Runners");
    assert_eq!(doc.authors, vec!["Ada Lovelace", "Grace Hopper"]);
    assert_eq!(doc.inventory.len(), 2);
    // Natural sort puts page2 before page10.
    assert!(doc.inventory[0].location.contains("page2.jpg"));
    assert!(doc.inventory[1].location.contains("page10.png"));
    assert!(doc.chapters[0].text.contains("An orbital rescue mission."));
    assert_eq!(
        doc.cover_image.as_ref().map(|(m, b)| (m.as_str(), b.as_slice())),
        Some(("image/jpeg", &fake_jpg[..]))
    );
    let fast_cover = calibre_formats::extract_cover_bytes(&cbz, BookFormat::Cbz)
        .expect("extract cover")
        .expect("cover present");
    assert_eq!(fast_cover.0, "image/jpeg");
    assert_eq!(fast_cover.1, fake_jpg);
}

#[test]
fn fb2_parser_extracts_metadata_sections_notes_and_cover() {
    let fb2 = br##"<?xml version="1.0" encoding="utf-8"?>
        <FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"
                     xmlns:l="http://www.w3.org/1999/xlink">
          <description>
            <title-info>
              <author><first-name>Leo</first-name><last-name>Tolstoy</last-name></author>
              <book-title>Short Tale</book-title>
              <lang>en</lang>
              <coverpage><image l:href="#cover.jpg"/></coverpage>
            </title-info>
            <document-info><id>fb2-test-1</id></document-info>
          </description>
          <body>
            <section>
              <title><p>Chapter One</p></title>
              <p>It was a bright morning.</p>
              <empty-line/>
              <p>Evening fell quietly.</p>
            </section>
          </body>
          <body name="notes">
            <section id="n1"><p>Footnote text here.</p></section>
          </body>
          <binary id="cover.jpg" content-type="image/jpeg">/9j/4AAQSkZJRgABAQEASABIAAD/2w==</binary>
        </FictionBook>"##;
    assert_eq!(detect_format(None, fb2), Some(BookFormat::Fb2));
    let doc = parse_bytes(fb2, BookFormat::Fb2, "tale.fb2", None).expect("parse fb2");
    assert_eq!(doc.title, "Short Tale");
    assert_eq!(doc.authors, vec!["Leo Tolstoy"]);
    assert_eq!(doc.identifier, "fb2-test-1");
    assert_eq!(doc.chapters.len(), 2);
    assert_eq!(doc.chapters[0].title, "Chapter One");
    assert!(doc.chapters[0].text.contains("It was a bright morning."));
    assert!(doc.chapters[0].text.contains("Evening fell quietly."));
    assert!(doc.chapters[1].blocks.iter().any(|b| b.kind == BlockKind::Note));
    assert!(doc.cover_image.is_some());
    assert_eq!(doc.cover_image.unwrap().0, "image/jpeg");
}

#[test]
fn markdown_pulldown_cmark_tables_footnotes_and_emphasis() {
    let md = b"# Guide\n\nSome **bold** text with a ref[^1].\n\nSome *italic* text.\n\n| ColA | ColB |\n| ---- | ---- |\n| 1    | 2    |\n\n[^1]: Note detail.\n";
    let doc = parse_bytes(md, BookFormat::Markdown, "guide.md", None).expect("parse md");
    let blocks = doc.all_blocks();
    assert!(blocks.iter().any(|b| b.strong && !b.emphasis && b.text.contains("bold")));
    assert!(blocks.iter().any(|b| b.emphasis && !b.strong && b.text.contains("italic")));
    assert!(blocks.iter().any(|b| b.kind == BlockKind::Table && b.text.contains("ColA | ColB")));
    assert!(blocks.iter().any(|b| b.kind == BlockKind::Note && b.text.contains("Note detail.")));
}

#[test]
fn pdf_objstm_outlines_ascii85_and_hex_filters() {
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    // Build a PDF 1.5 with /ObjStm containing Catalog (1), Pages (2), Page (3), Outlines (5), Item (6).
    let stream_content = b"BT /F1 12 Tf 72 720 Td (Hello from compressed ObjStm and Outlines!) Tj ET";
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(stream_content).unwrap();
    let compressed_page = enc.finish().unwrap();

    // Hex-encode the compressed stream to exercise [/ASCIIHexDecode /FlateDecode] pipeline.
    let mut hex_stream = String::new();
    for b in &compressed_page {
        hex_stream.push_str(&format!("{b:02X}"));
    }
    hex_stream.push('>');

    let o1 = b"<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R >>";
    let o2 = b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>";
    let o3 = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>";
    let o5 = b"<< /Type /Outlines /First 6 0 R /Last 6 0 R >>";
    let o6 = b"<< /Title (Bookmark Alpha) /Parent 5 0 R /Dest [3 0 R /Fit] >>";

    let mut objstm_body = Vec::new();
    let mut offsets = Vec::new();
    for (id, body) in [(1u32, &o1[..]), (2, &o2[..]), (3, &o3[..]), (5, &o5[..]), (6, &o6[..])] {
        offsets.push((id, objstm_body.len()));
        objstm_body.extend_from_slice(body);
        objstm_body.push(b'\n');
    }
    let header_str: String = offsets
        .iter()
        .map(|(id, off)| format!("{id} {off} "))
        .collect();
    let first = header_str.len();
    let mut objstm_raw = header_str.into_bytes();
    objstm_raw.extend_from_slice(&objstm_body);

    let mut enc2 = ZlibEncoder::new(Vec::new(), Compression::default());
    enc2.write_all(&objstm_raw).unwrap();
    let objstm_compressed = enc2.finish().unwrap();

    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.5\n");
    pdf.extend_from_slice(
        format!(
            "4 0 obj\n<< /Length {} /Filter [/ASCIIHexDecode /FlateDecode] >>\nstream\n{hex_stream}\nendstream\nendobj\n",
            hex_stream.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(
        format!(
            "7 0 obj\n<< /Type /ObjStm /N 5 /First {first} /Length {} /Filter /FlateDecode >>\nstream\n",
            objstm_compressed.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(&objstm_compressed);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");
    pdf.extend_from_slice(b"trailer\n<< /Root 1 0 R >>\n%%EOF\n");

    let doc = parse_bytes(&pdf, BookFormat::Pdf, "modern.pdf", None).expect("parse pdf 1.5");
    assert_eq!(doc.chapters.len(), 1);
    assert_eq!(doc.chapters[0].title, "Bookmark Alpha");
    assert!(
        doc.chapters[0]
            .text
            .contains("Hello from compressed ObjStm and Outlines!")
    );
}
