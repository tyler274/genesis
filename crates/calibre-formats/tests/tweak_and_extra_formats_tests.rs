use std::collections::BTreeMap;
use std::io::{Cursor, Write};

use calibre_formats::{
    Block, BlockKind, BookCheckSeverity, Chapter, ConvertOptions, Document, TocEntry,
    apply_convert_options, check_epub_book, edit_epub_toc, extract_toc_entries,
    inspect_epub_entries, parse_htmlz_bytes, parse_odt_bytes, parse_rtf_bytes, read_epub_entry,
    repack_epub, smarten_punctuation, unpack_epub, write_epub_bytes, write_epub_entry,
};
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn sample_epub() -> Vec<u8> {
    let ch1 = Chapter::from_blocks(
        "Opening",
        vec![
            Block::new("b1", BlockKind::Heading, "ch1", "Chapter One"),
            Block::new(
                "b2",
                BlockKind::Paragraph,
                "ch1",
                "\"Wait--did you see that...\" she asked (1999-2001).",
            ),
        ],
    );
    let doc = Document::new("Sample Book", "EPUB", vec![ch1]);
    write_epub_bytes(&doc).expect("write sample epub")
}

#[test]
fn tweak_book_inspect_edit_toc_check_smarten_unpack_repack() {
    let epub = sample_epub();

    // Inspect entries
    let entries = inspect_epub_entries(&epub).expect("inspect");
    assert_eq!(entries[0].name, "mimetype");
    assert!(entries.iter().any(|e| e.name.ends_with(".opf")));

    // Check clean EPUB has no errors
    let issues = check_epub_book(&epub).expect("check clean epub");
    assert!(
        issues.iter().all(|i| i.severity != BookCheckSeverity::Error),
        "unexpected errors: {issues:?}"
    );

    // Edit an entry & verify round-trip
    let css = b"body { font-family: Georgia, serif; }";
    let with_css = write_epub_entry(&epub, "OEBPS/style.css", css).expect("write css");
    assert_eq!(read_epub_entry(&with_css, "OEBPS/style.css").unwrap(), css);

    // Edit ToC (EPUB 3 nav and/or EPUB 2 NCX)
    let new_toc = vec![TocEntry {
        title: "Edited Opening".into(),
        href: "ch01.xhtml".into(),
        children: vec![TocEntry {
            title: "Sub-Section".into(),
            href: "ch01.xhtml#sub".into(),
            children: vec![],
        }],
    }];
    let with_toc = edit_epub_toc(&with_css, &new_toc).expect("edit toc");
    let toc_entries = inspect_epub_entries(&with_toc).unwrap();
    let nav_name = toc_entries
        .iter()
        .find(|e| e.name.contains("nav") || e.name.ends_with(".ncx"))
        .map(|e| e.name.clone())
        .expect("nav or ncx entry");
    let nav_body = String::from_utf8(read_epub_entry(&with_toc, &nav_name).unwrap()).unwrap();
    assert!(nav_body.contains("Edited Opening"));
    assert!(nav_body.contains("Sub-Section"));

    // Inject broken internal link -> check_epub_book reports warning
    let bad_xhtml = br#"<?xml version="1.0" encoding="UTF-8"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>Bad</title></head><body><a href="missing_page.xhtml">Broken</a></body></html>"#;
    let first_xhtml = toc_entries
        .iter()
        .find(|e| e.name.ends_with(".xhtml") && !e.name.contains("nav"))
        .map(|e| e.name.clone())
        .expect("content xhtml");
    let broken_epub = write_epub_entry(&with_toc, &first_xhtml, bad_xhtml).unwrap();
    let broken_issues = check_epub_book(&broken_epub).unwrap();
    assert!(
        broken_issues.iter().any(|i| i.code == "broken_link"),
        "expected broken_link issue, got {broken_issues:?}"
    );

    // Smarten punctuation preserves XML tags verbatim
    let raw = r#"<p class="lead">"Hello--world..." 'yes' 1990-1999</p>"#;
    let smart = smarten_punctuation(raw);
    assert!(smart.contains(r#"<p class="lead">"#), "tag mutated: {smart}");
    assert!(smart.contains("“Hello—world…”"), "smart quotes/dash/ellipsis: {smart}");
    assert!(smart.contains("‘yes’"), "smart single quotes: {smart}");
    assert!(smart.contains("1990–1999"), "en-dash: {smart}");

    // Unpack & repack round-trip keeps mimetype first and passes check_epub_book
    let tmp = TempDir::new().unwrap();
    let unpacked_dir = tmp.path().join("unpacked");
    let extracted = unpack_epub(&with_toc, &unpacked_dir).expect("unpack");
    assert!(!extracted.is_empty());
    let repacked = repack_epub(&unpacked_dir).expect("repack");
    let repacked_entries = inspect_epub_entries(&repacked).unwrap();
    assert_eq!(repacked_entries[0].name, "mimetype");
    let repacked_issues = check_epub_book(&repacked).unwrap();
    assert!(
        repacked_issues
            .iter()
            .all(|i| i.severity != BookCheckSeverity::Error),
        "repack errors: {repacked_issues:?}"
    );
}

#[test]
fn extra_formats_rtf_odt_htmlz_and_convert_options() {
    // 1. RTF reader
    let rtf = br#"{\rtf1\ansi{\fonttbl{\f0 Times New Roman;}}Hello \emdash\ world!\par Second line with caf\'e9 and \u9733? star.\par}"#;
    let rtf_doc = parse_rtf_bytes(rtf, "notes.rtf").expect("parse rtf");
    assert_eq!(rtf_doc.format, "RTF");
    let rtf_text = rtf_doc.chapters[0].text.as_str();
    assert!(rtf_text.contains("Hello — world!"), "got: {rtf_text}");
    assert!(rtf_text.contains("café"), "got: {rtf_text}");
    assert!(rtf_text.contains('★'), "got: {rtf_text}");

    // 2. ODT reader
    let odt_bytes = {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut z = ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            z.start_file("meta.xml", opts).unwrap();
            z.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <office:meta><dc:title>My ODT Novel</dc:title><dc:creator>Ada Lovelace</dc:creator><dc:language>en</dc:language></office:meta>
</office:document-meta>"#,
            )
            .unwrap();
            z.start_file("content.xml", opts).unwrap();
            z.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:body><office:text>
    <text:h text:outline-level="1">Chapter 1</text:h>
    <text:p>Analytical   engines dream of elec- tronic sheep.</text:p>
    <text:p>"Wait--truly..."</text:p>
  </office:text></office:body>
</office:document-content>"#,
            )
            .unwrap();
            z.finish().unwrap();
        }
        buf.into_inner()
    };
    let odt_doc = parse_odt_bytes(&odt_bytes, "novel.odt").expect("parse odt");
    assert_eq!(odt_doc.title, "My ODT Novel");
    assert_eq!(odt_doc.authors, vec!["Ada Lovelace"]);
    assert!(odt_doc.chapters[0].text.contains("Analytical"));

    // 3. ConvertOptions (heuristic cleanup, smarten punctuation, CSS rules, regex chapter split, TOC)
    let mut css_rules = BTreeMap::new();
    css_rules.insert("font-size".into(), "1em".into());
    let opts = ConvertOptions {
        smarten_punctuation: true,
        heuristic_cleanup: true,
        css_transform_rules: css_rules,
        chapter_regex: Some(r"^Chapter \d+".into()),
        generate_toc: true,
    };
    let converted = apply_convert_options(odt_doc, &opts).expect("apply convert options");
    let full = converted.chapters[0].text.as_str();
    assert!(full.contains("electronic sheep"), "expected dehyphenation: {full}");
    assert!(full.contains("“Wait—truly…”"), "expected smart quotes: {full}");
    assert!(
        converted.notices.iter().any(|n| n.contains("css_transform_rules")),
        "missing css notice: {:?}",
        converted.notices
    );
    assert!(
        converted.notices.iter().any(|n| n.contains("toc generated")),
        "missing toc notice: {:?}",
        converted.notices
    );
    assert_eq!(extract_toc_entries(&converted)[0].title, "Chapter 1");

    // 4. HTMLZ reader
    let htmlz_bytes = {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut z = ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            z.start_file("index.html", opts).unwrap();
            z.write_all(b"<html><body><h1>Prologue</h1><p>Welcome to HTMLZ.</p></body></html>")
                .unwrap();
            z.start_file("metadata.opf", opts).unwrap();
            z.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>HTMLZ Story</dc:title>
    <dc:creator>Grace Hopper</dc:creator>
    <dc:language>en</dc:language>
  </metadata>
</package>"#,
            )
            .unwrap();
            z.start_file("cover.jpg", opts).unwrap();
            z.write_all(b"\xff\xd8\xff\xe0cover").unwrap();
            z.finish().unwrap();
        }
        buf.into_inner()
    };
    let htmlz_doc = parse_htmlz_bytes(&htmlz_bytes, "story.htmlz").expect("parse htmlz");
    assert_eq!(htmlz_doc.format, "HTMLZ");
    assert_eq!(htmlz_doc.title, "HTMLZ Story");
    assert_eq!(htmlz_doc.authors, vec!["Grace Hopper"]);
    assert!(htmlz_doc.cover_image.is_some());
    assert!(htmlz_doc.chapters[0].text.contains("Welcome to HTMLZ."));
}
