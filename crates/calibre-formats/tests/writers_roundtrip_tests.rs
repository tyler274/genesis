use calibre_formats::{
    Block, BlockKind, BookFormat, Chapter, Document, EpubMetadataUpdate, check_epub_book,
    detect_format, embed_docx_metadata, embed_fb2_metadata, embed_htmlz_metadata,
    embed_txtz_metadata, extract_cover_bytes, parse_bytes, parse_htmlz_bytes, parse_rtf_bytes,
    parse_txtz_bytes, polish_epub_bytes, write_azw3_bytes, write_docx_bytes, write_fb2_bytes,
    write_htmlz_bytes, write_kepub_bytes, write_mobi_bytes, write_pdf_bytes, write_rtf_bytes,
    write_txtz_bytes,
};

fn sample_document() -> Document {
    let ch1 = Chapter::from_blocks(
        "Chapter One: Dawn",
        vec![
            Block::new("c1:h1", BlockKind::Heading, "c1#h1", "Chapter One: Dawn"),
            Block::new(
                "c1:p1",
                BlockKind::Paragraph,
                "c1#p1",
                "Stars faded over the ridge & the valley woke.",
            ),
            {
                let mut b = Block::new(
                    "c1:p2",
                    BlockKind::Paragraph,
                    "c1#p2",
                    "A whispered line in emphasis.",
                );
                b.emphasis = true;
                b
            },
            Block::new("c1:sb", BlockKind::SceneBreak, "c1#sb", "* * *"),
            Block::new(
                "c1:tbl",
                BlockKind::Table,
                "c1#tbl",
                "Name | Role; Ada | Engineer",
            ),
            Block::new(
                "c1:note",
                BlockKind::Note,
                "c1#n1",
                "Footnote explaining the ridge.",
            ),
        ],
    );
    let ch2 = Chapter::from_blocks(
        "Chapter Two: Horizon",
        vec![
            Block::new(
                "c2:h1",
                BlockKind::Heading,
                "c2#h1",
                "Chapter Two: Horizon",
            ),
            Block::new(
                "c2:p1",
                BlockKind::Paragraph,
                "c2#p1",
                "They marched east across the plain.",
            ),
            Block::new(
                "c2:cap",
                BlockKind::Caption,
                "c2#cap",
                "Figure 1: Route map",
            ),
        ],
    );

    let mut doc = Document::new("Dawn & Horizon", "EPUB", vec![ch1, ch2]);
    doc.authors = vec!["Ada Lovelace".to_string(), "Grace Hopper".to_string()];
    doc.language = "en".to_string();
    doc.identifier = "urn:isbn:9780000000001".to_string();
    doc.cover_image = Some((
        "image/png".to_string(),
        vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4],
    ));
    doc
}

#[test]
fn htmlz_writer_round_trips_with_reader() {
    let doc = sample_document();
    let bytes = write_htmlz_bytes(&doc).expect("write_htmlz_bytes should succeed");
    let parsed = parse_htmlz_bytes(&bytes, "dawn.htmlz").expect("parse_htmlz_bytes should succeed");

    assert_eq!(parsed.format, "HTMLZ");
    assert_eq!(parsed.title, "Dawn & Horizon");
    assert_eq!(parsed.authors, vec!["Ada Lovelace", "Grace Hopper"]);
    assert_eq!(parsed.language, "en");
    assert_eq!(parsed.identifier, "urn:isbn:9780000000001");
    assert_eq!(parsed.cover_image.as_ref().map(|(m, _)| m.as_str()), Some("image/png"));
    assert_eq!(parsed.cover_image.as_ref().map(|(_, b)| b.as_slice()), doc.cover_image.as_ref().map(|(_, b)| b.as_slice()));

    let all_text: String = parsed
        .chapters
        .iter()
        .map(|c| c.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all_text.contains("Stars faded over the ridge & the valley woke."));
    assert!(all_text.contains("They marched east across the plain."));
    assert!(all_text.contains("Footnote explaining the ridge."));
    assert!(all_text.contains("Ada"));
    assert!(all_text.contains("Engineer"));
}

#[test]
fn fb2_writer_round_trips_with_reader() {
    let doc = sample_document();
    let bytes = write_fb2_bytes(&doc).expect("write_fb2_bytes should succeed");
    assert_eq!(detect_format(None, &bytes), Some(BookFormat::Fb2));

    let parsed = parse_bytes(&bytes, BookFormat::Fb2, "dawn.fb2", None)
        .expect("parse_bytes FB2 should succeed");

    assert_eq!(parsed.format, "FB2");
    assert_eq!(parsed.title, "Dawn & Horizon");
    assert_eq!(parsed.authors, vec!["Ada Lovelace", "Grace Hopper"]);
    assert_eq!(parsed.language, "en");
    assert_eq!(parsed.identifier, "urn:isbn:9780000000001");
    assert_eq!(parsed.cover_image, doc.cover_image);

    assert!(parsed.chapters.len() >= 2);
    let all_text: String = parsed
        .chapters
        .iter()
        .map(|c| c.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all_text.contains("Stars faded over the ridge & the valley woke."));
    assert!(all_text.contains("They marched east across the plain."));
    assert!(all_text.contains("Footnote explaining the ridge."));
    assert!(all_text.contains("Name | Role; Ada | Engineer"));

    assert!(
        parsed
            .chapters
            .iter()
            .flat_map(|c| c.blocks.iter())
            .any(|b| b.kind == BlockKind::Note && b.text.contains("Footnote explaining the ridge."))
    );
    assert!(
        parsed
            .chapters
            .iter()
            .flat_map(|c| c.blocks.iter())
            .any(|b| b.kind == BlockKind::Table && b.text.contains("Ada | Engineer"))
    );
}

#[test]
fn docx_writer_round_trips_with_reader() {
    let doc = sample_document();
    let bytes = write_docx_bytes(&doc).expect("write_docx_bytes should succeed");
    assert_eq!(detect_format(None, &bytes), Some(BookFormat::Docx));

    let parsed = parse_bytes(&bytes, BookFormat::Docx, "dawn.docx", None)
        .expect("parse_bytes DOCX should succeed");

    assert_eq!(parsed.format, "DOCX");
    assert_eq!(parsed.title, "Dawn & Horizon");
    assert_eq!(parsed.authors, vec!["Ada Lovelace & Grace Hopper"]);

    let all_text: String = parsed
        .chapters
        .iter()
        .map(|c| c.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all_text.contains("Chapter One: Dawn"));
    assert!(all_text.contains("Stars faded over the ridge & the valley woke."));
    assert!(all_text.contains("They marched east across the plain."));
    assert!(all_text.contains("Footnote explaining the ridge."));
    assert!(all_text.contains("Ada | Engineer"));

    assert!(
        parsed
            .chapters
            .iter()
            .flat_map(|c| c.blocks.iter())
            .any(|b| b.kind == BlockKind::Note && b.text.contains("Footnote explaining the ridge."))
    );
    assert!(
        parsed
            .chapters
            .iter()
            .flat_map(|c| c.blocks.iter())
            .any(|b| b.kind == BlockKind::Table && b.text.contains("Ada | Engineer"))
    );
    assert!(
        parsed
            .chapters
            .iter()
            .flat_map(|c| c.blocks.iter())
            .any(|b| b.kind == BlockKind::Caption && b.text.contains("Figure 1"))
    );
}

#[test]
fn pdf_writer_round_trips_with_reader() {
    let doc = sample_document();
    let bytes = write_pdf_bytes(&doc).expect("write_pdf_bytes should succeed");
    assert_eq!(detect_format(None, &bytes), Some(BookFormat::Pdf));

    let parsed = parse_bytes(&bytes, BookFormat::Pdf, "dawn.pdf", None)
        .expect("parse_bytes PDF should succeed");

    assert_eq!(parsed.format, "PDF");
    assert_eq!(parsed.title, "Dawn & Horizon");
    assert_eq!(parsed.authors, vec!["Ada Lovelace & Grace Hopper"]);
    assert!(parsed.chapters.len() >= 2);

    let all_text: String = parsed
        .chapters
        .iter()
        .map(|c| c.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all_text.contains("Chapter One: Dawn"), "got: {all_text}");
    assert!(
        all_text.contains("Stars faded over the ridge & the valley woke."),
        "got: {all_text}"
    );
    assert!(
        all_text.contains("They marched east across the plain."),
        "got: {all_text}"
    );
    assert!(
        all_text.contains("Footnote explaining the ridge."),
        "got: {all_text}"
    );
}

#[test]
fn kepub_writer_round_trips_with_reader_and_passes_check() {
    let doc = sample_document();
    let bytes = write_kepub_bytes(&doc).expect("write_kepub_bytes should succeed");
    assert_eq!(
        detect_format(Some(std::path::Path::new("dawn.kepub")), &bytes),
        Some(BookFormat::Epub)
    );

    let issues = check_epub_book(&bytes).expect("check_epub_book on kepub");
    assert!(
        issues
            .iter()
            .all(|i| i.severity != calibre_formats::BookCheckSeverity::Error),
        "unexpected kepub errors: {issues:?}"
    );

    // Confirm Kobo span markup exists inside chapter XHTML.
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    let mut ch1_xml = String::new();
    std::io::Read::read_to_string(
        &mut zip.by_name("OEBPS/chapter-0001.xhtml").unwrap(),
        &mut ch1_xml,
    )
    .unwrap();
    assert!(ch1_xml.contains("id=\"book-columns\""));
    assert!(ch1_xml.contains("class=\"koboSpan\" id=\"kobo.1.1\""));

    let parsed = parse_bytes(&bytes, BookFormat::Epub, "dawn.kepub", None)
        .expect("parse_bytes KEPUB should succeed");
    assert_eq!(parsed.title, "Dawn & Horizon");
    assert_eq!(parsed.authors, vec!["Ada Lovelace", "Grace Hopper"]);
    assert_eq!(parsed.language, "en");
    assert_eq!(parsed.identifier, "urn:isbn:9780000000001");
    assert_eq!(parsed.cover_image, doc.cover_image);

    let all_text: String = parsed
        .chapters
        .iter()
        .map(|c| c.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all_text.contains("Stars faded over the ridge & the valley woke."));
    assert!(all_text.contains("They marched east across the plain."));
}

#[test]
fn txtz_writer_round_trips_with_reader() {
    let doc = sample_document();
    let bytes = write_txtz_bytes(&doc).expect("write_txtz_bytes should succeed");
    assert_eq!(
        detect_format(Some(std::path::Path::new("dawn.txtz")), &bytes),
        Some(BookFormat::Txt)
    );
    assert_eq!(detect_format(None, &bytes), Some(BookFormat::Txt));

    let parsed = parse_txtz_bytes(&bytes, "dawn.txtz").expect("parse_txtz_bytes should succeed");
    assert_eq!(parsed.format, "TXTZ");
    assert_eq!(parsed.title, "Dawn & Horizon");
    assert_eq!(parsed.authors, vec!["Ada Lovelace", "Grace Hopper"]);
    assert_eq!(parsed.language, "en");
    assert_eq!(parsed.identifier, "urn:isbn:9780000000001");
    assert_eq!(parsed.cover_image, doc.cover_image);

    let via_dispatch = parse_bytes(&bytes, BookFormat::Txt, "dawn.txtz", None)
        .expect("parse_bytes BookFormat::Txt should dispatch TXTZ");
    assert_eq!(via_dispatch.format, "TXTZ");
    assert_eq!(via_dispatch.title, "Dawn & Horizon");

    let all_text: String = parsed
        .chapters
        .iter()
        .map(|c| c.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all_text.contains("Stars faded over the ridge & the valley woke."));
    assert!(all_text.contains("They marched east across the plain."));
}

#[test]
fn rtf_writer_round_trips_with_reader_and_unicode() {
    let mut doc = sample_document();
    doc.chapters[0].blocks.push(Block::new(
        "c1:uni",
        BlockKind::Paragraph,
        "c1#uni",
        "Café notes — “stars” ★ & {braces}\\slash.",
    ));
    let bytes = write_rtf_bytes(&doc).expect("write_rtf_bytes should succeed");
    let parsed = parse_rtf_bytes(&bytes, "dawn.rtf").expect("parse_rtf_bytes should succeed");
    assert_eq!(parsed.format, "RTF");

    let all_text = &parsed.chapters[0].text;
    assert!(all_text.contains("Chapter One: Dawn"), "got: {all_text}");
    assert!(
        all_text.contains("Stars faded over the ridge & the valley woke."),
        "got: {all_text}"
    );
    assert!(all_text.contains("Café notes — “stars” ★ & {braces}\\slash."), "got: {all_text}");
    assert!(
        all_text.contains("They marched east across the plain."),
        "got: {all_text}"
    );
}

#[test]
fn mobi_and_azw3_writers_round_trip_with_reader_and_cover() {
    let mut doc = sample_document();
    // Use a >16-byte PNG cover so MOBI/AZW3 extract_mobi_cover returns it.
    let cover_png = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 1, 2,
        3, 4, 5, 6, 7, 8,
    ];
    doc.cover_image = Some(("image/png".to_string(), cover_png.clone()));

    let mobi_bytes = write_mobi_bytes(&doc).expect("write_mobi_bytes should succeed");
    assert_eq!(detect_format(None, &mobi_bytes), Some(BookFormat::Mobi));
    let parsed_mobi = parse_bytes(&mobi_bytes, BookFormat::Mobi, "dawn.mobi", None)
        .expect("parse_bytes MOBI should succeed");
    assert_eq!(parsed_mobi.format, "MOBI");
    assert_eq!(parsed_mobi.title, "Dawn & Horizon");
    assert_eq!(parsed_mobi.authors, vec!["Ada Lovelace", "Grace Hopper"]);
    assert_eq!(parsed_mobi.language, "en");
    assert_eq!(parsed_mobi.identifier, "urn:isbn:9780000000001");
    assert_eq!(
        extract_cover_bytes(&mobi_bytes, BookFormat::Mobi).unwrap(),
        Some(("image/png".to_string(), cover_png.clone()))
    );
    let mobi_text: String = parsed_mobi
        .chapters
        .iter()
        .map(|c| c.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(mobi_text.contains("Stars faded over the ridge & the valley woke."));
    assert!(mobi_text.contains("They marched east across the plain."));

    let azw3_bytes = write_azw3_bytes(&doc).expect("write_azw3_bytes should succeed");
    let parsed_azw3 = parse_bytes(&azw3_bytes, BookFormat::Azw3, "dawn.azw3", None)
        .expect("parse_bytes AZW3 should succeed");
    assert_eq!(parsed_azw3.format, "AZW3");
    assert_eq!(parsed_azw3.title, "Dawn & Horizon");
    assert_eq!(
        extract_cover_bytes(&azw3_bytes, BookFormat::Azw3).unwrap(),
        Some(("image/png".to_string(), cover_png))
    );
}

#[test]
fn extra_extensions_map_cleanly() {
    assert_eq!(BookFormat::from_extension("kepub"), Some(BookFormat::Epub));
    assert_eq!(BookFormat::from_extension("txtz"), Some(BookFormat::Txt));
    assert_eq!(BookFormat::from_extension("fbz"), Some(BookFormat::Fb2));
    assert_eq!(BookFormat::from_extension("docm"), Some(BookFormat::Docx));
    assert_eq!(BookFormat::from_extension("text"), Some(BookFormat::Txt));
}

#[test]
fn metadata_embedders_update_htmlz_txtz_fb2_docx_kepub() {
    let doc = sample_document();
    let update = EpubMetadataUpdate {
        title: Some("Revised Title".to_string()),
        authors: Some(vec!["Grace Hopper".to_string()]),
        subjects: Some(vec!["Computing".to_string(), "History".to_string()]),
        description: Some("Updated description.".to_string()),
        language: Some("fr".to_string()),
        publisher: Some("Babbage Press".to_string()),
        identifier: Some("urn:isbn:9780000000099".to_string()),
    };
    let fake_jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];

    // HTMLZ
    let htmlz = write_htmlz_bytes(&doc).unwrap();
    let htmlz_updated = embed_htmlz_metadata(&htmlz, &update, Some(&fake_jpeg)).unwrap();
    let htmlz_parsed = parse_htmlz_bytes(&htmlz_updated, "rev.htmlz").unwrap();
    assert_eq!(htmlz_parsed.title, "Revised Title");
    assert_eq!(htmlz_parsed.authors, vec!["Grace Hopper"]);
    assert_eq!(htmlz_parsed.language, "fr");
    assert_eq!(htmlz_parsed.identifier, "urn:isbn:9780000000099");

    // TXTZ
    let txtz = write_txtz_bytes(&doc).unwrap();
    let txtz_updated = embed_txtz_metadata(&txtz, &update, Some(&fake_jpeg)).unwrap();
    let txtz_parsed = parse_txtz_bytes(&txtz_updated, "rev.txtz").unwrap();
    assert_eq!(txtz_parsed.title, "Revised Title");
    assert_eq!(txtz_parsed.authors, vec!["Grace Hopper"]);
    assert_eq!(txtz_parsed.language, "fr");

    // FB2
    let fb2 = write_fb2_bytes(&doc).unwrap();
    let fb2_updated = embed_fb2_metadata(&fb2, &update, Some(&fake_jpeg)).unwrap();
    let fb2_parsed = parse_bytes(&fb2_updated, BookFormat::Fb2, "rev.fb2", None).unwrap();
    assert_eq!(fb2_parsed.title, "Revised Title");
    assert_eq!(fb2_parsed.authors, vec!["Grace Hopper"]);
    assert_eq!(fb2_parsed.language, "fr");
    assert_eq!(fb2_parsed.identifier, "urn:isbn:9780000000099");
    assert_eq!(
        fb2_parsed.cover_image,
        Some(("image/jpeg".to_string(), fake_jpeg.clone()))
    );

    // DOCX
    let docx = write_docx_bytes(&doc).unwrap();
    let docx_updated = embed_docx_metadata(&docx, &update).unwrap();
    let docx_parsed = parse_bytes(&docx_updated, BookFormat::Docx, "rev.docx", None).unwrap();
    assert_eq!(docx_parsed.title, "Revised Title");
    assert_eq!(docx_parsed.authors, vec!["Grace Hopper"]);

    // KEPUB (via polish_epub_bytes)
    let kepub = write_kepub_bytes(&doc).unwrap();
    let kepub_updated = polish_epub_bytes(&kepub, &update, Some(&fake_jpeg)).unwrap();
    let kepub_parsed = parse_bytes(&kepub_updated, BookFormat::Epub, "rev.kepub", None).unwrap();
    assert_eq!(kepub_parsed.title, "Revised Title");
    assert_eq!(kepub_parsed.authors, vec!["Grace Hopper"]);
    assert_eq!(kepub_parsed.language, "fr");
}

#[test]
fn writers_reject_empty_document() {
    let empty = Document::new("Empty", "TXT", vec![]);
    assert!(write_htmlz_bytes(&empty).is_err());
    assert!(write_fb2_bytes(&empty).is_err());
    assert!(write_docx_bytes(&empty).is_err());
    assert!(write_pdf_bytes(&empty).is_err());
    assert!(write_kepub_bytes(&empty).is_err());
    assert!(write_txtz_bytes(&empty).is_err());
    assert!(write_rtf_bytes(&empty).is_err());
    assert!(write_mobi_bytes(&empty).is_err());
    assert!(write_azw3_bytes(&empty).is_err());
}
