#![deny(warnings)]

use std::io::{Cursor, Read};

use genesis_formats::{
    Block, BlockKind, BookFormat, Chapter, Document, EpubMetadataUpdate, extract_cover_bytes,
    issue_to_epub_bytes, parse_bytes, parse_feed_xml, polish_epub_bytes, write_epub_bytes,
};
use zip::{CompressionMethod, ZipArchive};

const SAMPLE_RSS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <channel>
    <title>Orbital Dispatch</title>
    <link>https://orbital.example.com</link>
    <description>Daily science &amp; engineering digest.</description>
    <language>en-us</language>
    <pubDate>Thu, 24 Dec 2026 12:00:00 GMT</pubDate>
    <item>
      <title>New Propulsion Findings</title>
      <link>https://orbital.example.com/propulsion</link>
      <dc:creator>Dr. Elena Vega</dc:creator>
      <pubDate>Thu, 24 Dec 2026 09:00:00 GMT</pubDate>
      <description>&lt;p&gt;Short summary.&lt;/p&gt;</description>
      <content:encoded><![CDATA[<p>First paragraph of the report.</p><p>Second paragraph with &amp; details.</p>]]></content:encoded>
    </item>
    <item>
      <title>Habitat Thermal Control</title>
      <link>https://orbital.example.com/thermal</link>
      <author>Marcus Hale</author>
      <description><![CDATA[<p>Radiator efficiency improved by 14%.</p>]]></description>
    </item>
  </channel>
</rss>"#;

const SAMPLE_ATOM: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom" xml:lang="en">
  <title>Rust Systems Weekly</title>
  <subtitle>Curated low-level notes</subtitle>
  <link rel="alternate" href="https://systems.example.com"/>
  <updated>2026-12-24T10:00:00Z</updated>
  <entry>
    <title>Zero-Copy Parsing Patterns</title>
    <author><name>Samira Patel</name></author>
    <link rel="alternate" href="https://systems.example.com/zero-copy"/>
    <published>2026-12-23T08:00:00Z</published>
    <content type="html">&lt;p&gt;Avoiding allocations keeps tail latency predictable.&lt;/p&gt;</content>
  </entry>
</feed>"#;

#[test]
fn rss_and_atom_feeds_convert_to_valid_chaptered_epub3() {
    let rss_issue = parse_feed_xml(SAMPLE_RSS).unwrap();
    assert_eq!(rss_issue.title, "Orbital Dispatch");
    assert_eq!(rss_issue.articles.len(), 2);
    assert_eq!(rss_issue.articles[0].author, "Dr. Elena Vega");

    let rss_epub = issue_to_epub_bytes(&rss_issue).unwrap();
    let mut z = ZipArchive::new(Cursor::new(&rss_epub)).unwrap();
    let first = z.by_index(0).unwrap();
    assert_eq!(first.name(), "mimetype");
    assert_eq!(first.compression(), CompressionMethod::Stored);
    drop(first);

    let parsed = parse_bytes(&rss_epub, BookFormat::Epub, "issue.epub", None).unwrap();
    assert_eq!(parsed.title, "Orbital Dispatch");
    assert_eq!(parsed.chapters.len(), 3); // masthead + 2 articles
    assert!(parsed.chapters[1].text.contains("First paragraph of the report."));
    assert!(parsed.chapters[1].text.contains("Second paragraph with & details."));
    assert!(parsed.chapters[2].text.contains("Radiator efficiency improved by 14%."));

    let atom_issue = parse_feed_xml(SAMPLE_ATOM).unwrap();
    assert_eq!(atom_issue.title, "Rust Systems Weekly");
    assert_eq!(atom_issue.articles.len(), 1);
    let atom_epub = issue_to_epub_bytes(&atom_issue).unwrap();
    let atom_doc = parse_bytes(&atom_epub, BookFormat::Epub, "atom.epub", None).unwrap();
    assert_eq!(atom_doc.title, "Rust Systems Weekly");
    assert_eq!(atom_doc.chapters.len(), 2);
    assert!(
        atom_doc.chapters[1]
            .text
            .contains("Avoiding allocations keeps tail latency predictable.")
    );
}

#[test]
fn polish_epub_updates_opf_metadata_and_embeds_cover_jpeg() {
    let mut doc = Document::new(
        "Original Title",
        "epub",
        vec![Chapter::from_blocks(
            "Chapter 1",
            vec![
                Block::new("h1", BlockKind::Heading, "ch1#h1", "Chapter 1"),
                Block::new("p1", BlockKind::Paragraph, "ch1#p1", "Hello polished world."),
            ],
        )],
    );
    doc.authors = vec!["Old Author".into()];
    doc.identifier = "urn:uuid:orig-123".into();
    let base_epub = write_epub_bytes(&doc).unwrap();

    // Minimal valid JPEG SOI + marker + EOI bytes
    let fake_cover_jpg: Vec<u8> = vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xD9,
    ];

    let update = EpubMetadataUpdate {
        title: Some("Polished Masterpiece".into()),
        authors: Some(vec!["Ada Lovelace".into(), "Grace Hopper".into()]),
        subjects: Some(vec!["Computing".into(), "History".into()]),
        description: Some("Updated & polished edition.".into()),
        publisher: Some("Calibre-RS Press".into()),
        ..Default::default()
    };

    let polished = polish_epub_bytes(&base_epub, &update, Some(&fake_cover_jpg)).unwrap();

    let mut archive = ZipArchive::new(Cursor::new(&polished)).unwrap();
    let first = archive.by_index(0).unwrap();
    assert_eq!(first.name(), "mimetype");
    assert_eq!(first.compression(), CompressionMethod::Stored);
    drop(first);

    let mut opf = String::new();
    archive
        .by_name("OEBPS/package.opf")
        .unwrap()
        .read_to_string(&mut opf)
        .unwrap();
    assert!(opf.contains("<dc:title>Polished Masterpiece</dc:title>"));
    assert!(opf.contains("<dc:creator>Ada Lovelace</dc:creator>"));
    assert!(opf.contains("<dc:creator>Grace Hopper</dc:creator>"));
    assert!(opf.contains("<dc:subject>Computing</dc:subject>"));
    assert!(opf.contains("<dc:subject>History</dc:subject>"));
    assert!(opf.contains("<dc:description>Updated &amp; polished edition.</dc:description>"));
    assert!(opf.contains("<dc:publisher>Calibre-RS Press</dc:publisher>"));
    assert!(opf.contains("properties=\"cover-image\""));
    assert!(opf.contains("<meta name=\"cover\" content=\"cover-image\"/>"));

    let mut embedded_cover = Vec::new();
    archive
        .by_name("OEBPS/cover.jpg")
        .unwrap()
        .read_to_end(&mut embedded_cover)
        .unwrap();
    assert_eq!(embedded_cover, fake_cover_jpg);

    let extracted = extract_cover_bytes(&polished, BookFormat::Epub).unwrap();
    assert!(extracted.is_some());
    assert_eq!(extracted.unwrap().1, fake_cover_jpg);

    let reparsed = parse_bytes(&polished, BookFormat::Epub, "polished.epub", None).unwrap();
    assert_eq!(reparsed.title, "Polished Masterpiece");
    assert_eq!(reparsed.authors, vec!["Ada Lovelace", "Grace Hopper"]);
    assert!(reparsed.chapters[0].text.contains("Hello polished world."));
}
