#![deny(warnings)]

use std::io::{Cursor, Read, Write};

use calibre_formats::{PolishOptions, polish_epub_with_options};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

fn build_fixture_epub2() -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    {
        let mut z = ZipWriter::new(&mut out);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        z.start_file("mimetype", stored).unwrap();
        z.write_all(b"application/epub+zip").unwrap();

        z.start_file("META-INF/container.xml", deflated).unwrap();
        z.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#,
        )
        .unwrap();

        z.start_file("OEBPS/content.opf", deflated).unwrap();
        z.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="bookid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="bookid">urn:uuid:test-polish-1</dc:identifier>
    <dc:title>Polish &amp; Shine</dc:title>
    <dc:creator>Ada Lovelace</dc:creator>
    <dc:language>en</dc:language>
    <dc:subject>Fiction</dc:subject>
    <dc:publisher>Genesis Press</dc:publisher>
    <dc:description>A remarkable story.</dc:description>
    <meta name="cover" content="cover-img"/>
  </metadata>
  <manifest>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="css" href="style.css" media-type="text/css"/>
    <item id="cover-img" href="images/cover.jpg" media-type="image/jpeg"/>
    <item id="used-img" href="images/used.png" media-type="image/png"/>
    <item id="orphan-img" href="images/orphan.png" media-type="image/png"/>
  </manifest>
  <spine>
    <itemref idref="ch1"/>
  </spine>
</package>"#,
        )
        .unwrap();

        z.start_file("OEBPS/ch1.xhtml", deflated).unwrap();
        z.write_all(
            r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
  <title>Chapter "One"</title>
  <link rel="stylesheet" type="text/css" href="style.css"/>
  <style>.inline { content: "keep-straight"; }</style>
</head>
<body>
  <p class="lead" id="intro">"Hello -- world..." she said about internationalization &amp; un&shy;derstanding.</p>
  <img src="images/used.png" alt="used"/>
</body>
</html>"#
                .as_bytes(),
        )
        .unwrap();

        z.start_file("OEBPS/style.css", deflated).unwrap();
        z.write_all(
            br#"@font-face { font-family: "BookFont"; src: local("Serif"); }
p.lead { color: #222; }
#intro { margin-top: 1em; }
.unused-class { display: none; }
#unused-id { color: red; }
blockquote.rare { font-style: italic; }
@media screen {
  .lead { line-height: 1.5; }
  .ghost { opacity: 0; }
}
"#,
        )
        .unwrap();

        z.start_file("OEBPS/images/cover.jpg", deflated).unwrap();
        z.write_all(&[0xFF, 0xD8, 0xFF, 0xD9]).unwrap();
        z.start_file("OEBPS/images/used.png", deflated).unwrap();
        z.write_all(b"PNG-USED").unwrap();
        z.start_file("OEBPS/images/orphan.png", deflated).unwrap();
        z.write_all(b"PNG-ORPHAN").unwrap();

        z.finish().unwrap();
    }
    out.into_inner()
}

fn read_zip_string(bytes: &[u8], name: &str) -> Option<String> {
    let mut z = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut entry = z.by_name(name).ok()?;
    let mut s = String::new();
    entry.read_to_string(&mut s).unwrap();
    Some(s)
}

#[test]
fn polish_expansions_cover_all_tier2_options() {
    let epub2 = build_fixture_epub2();

    let (polished, report) = polish_epub_with_options(
        &epub2,
        &PolishOptions {
            smarten_punctuation: true,
            remove_unused_css: true,
            remove_unused_images: true,
            insert_jacket: true,
            remove_soft_hyphens: true,
            add_soft_hyphens: true,
            upgrade_epub3: true,
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(report.smartened_files, 1);
    assert!(report.removed_css_rules >= 4, "got {}", report.removed_css_rules);
    assert_eq!(report.removed_images, vec!["OEBPS/images/orphan.png".to_string()]);
    assert!(report.jacket_inserted);
    assert_eq!(report.soft_hyphens_removed, 1);
    assert!(report.soft_hyphens_added >= 1);
    assert!(report.upgraded_epub3);

    // mimetype remains first and stored.
    let mut z = ZipArchive::new(Cursor::new(&polished)).unwrap();
    let first = z.by_index(0).unwrap();
    assert_eq!(first.name(), "mimetype");
    assert_eq!(first.compression(), CompressionMethod::Stored);
    drop(first);

    // Smart punctuation applied in body, skipped in <head>/<style>.
    let ch1 = read_zip_string(&polished, "OEBPS/ch1.xhtml").unwrap();
    assert!(ch1.contains("<title>Chapter \"One\"</title>"));
    assert!(ch1.contains(".inline { content: \"keep-straight\"; }"));
    assert!(ch1.contains('“') && ch1.contains('—') && ch1.contains('…'));
    assert!(!ch1.contains("&shy;"));
    assert!(ch1.contains('\u{00AD}'));

    // Unused CSS removed, used + @font-face retained.
    let css = read_zip_string(&polished, "OEBPS/style.css").unwrap();
    assert!(css.contains("@font-face"));
    assert!(css.contains("p.lead"));
    assert!(css.contains("#intro"));
    assert!(!css.contains(".unused-class"));
    assert!(!css.contains("#unused-id"));
    assert!(!css.contains("blockquote.rare"));
    assert!(!css.contains(".ghost"));

    // Orphan image removed, used and cover images preserved.
    assert!(read_zip_string(&polished, "OEBPS/images/orphan.png").is_none());
    let mut z2 = ZipArchive::new(Cursor::new(&polished)).unwrap();
    assert!(z2.by_name("OEBPS/images/cover.jpg").is_ok());
    assert!(z2.by_name("OEBPS/images/used.png").is_ok());

    // Jacket inserted and listed first in spine.
    let jacket = read_zip_string(&polished, "OEBPS/jacket.xhtml").unwrap();
    assert!(jacket.contains("Polish &amp; Shine"));
    assert!(jacket.contains("Ada Lovelace"));

    // Upgraded to EPUB 3 with dcterms:modified and nav.xhtml.
    let opf = read_zip_string(&polished, "OEBPS/content.opf").unwrap();
    assert!(opf.contains("version=\"3.0\""));
    assert!(opf.contains("property=\"dcterms:modified\""));
    assert!(opf.contains("properties=\"nav\""));
    assert!(!opf.contains("orphan.png"));
    let nav = read_zip_string(&polished, "OEBPS/nav.xhtml").unwrap();
    assert!(nav.contains("epub:type=\"toc\""));

    // Remove jacket and soft hyphens cleanly.
    let (stripped, strip_report) = polish_epub_with_options(
        &polished,
        &PolishOptions {
            remove_jacket: true,
            remove_soft_hyphens: true,
            upgrade_epub3: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(strip_report.jacket_removed);
    assert!(strip_report.soft_hyphens_removed >= 1);
    assert!(!strip_report.upgraded_epub3); // already EPUB 3 with nav & modified
    assert!(read_zip_string(&stripped, "OEBPS/jacket.xhtml").is_none());
    let stripped_ch1 = read_zip_string(&stripped, "OEBPS/ch1.xhtml").unwrap();
    assert!(!stripped_ch1.contains('\u{00AD}'));
}
