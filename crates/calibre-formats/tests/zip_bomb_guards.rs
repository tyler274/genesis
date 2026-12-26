//! Integration tests verifying per-entry and cumulative decompression caps
//! across EPUB, CBZ, DOCX, and CBT archive parsers.

use std::io::{Cursor, Write};

use calibre_formats::error::FormatError;
use calibre_formats::formats::cbz::{extract_cbz_cover, parse_cbz_bytes};
use calibre_formats::formats::comics::parse_cbt_bytes;
use calibre_formats::formats::docx::parse_docx_bytes;
use calibre_formats::formats::epub::parse_epub_bytes;
use flate2::Compression;
use flate2::write::GzEncoder;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const MIB: usize = 1024 * 1024;
static ONE_MIB_ZEROS: [u8; MIB] = [0u8; MIB];

fn write_repeated<W: Write>(writer: &mut W, byte: u8, total_mib: usize) {
    let chunk = if byte == 0 {
        None
    } else {
        Some(vec![byte; MIB])
    };
    let slice = chunk.as_deref().unwrap_or(&ONE_MIB_ZEROS);
    for _ in 0..total_mib {
        writer.write_all(slice).expect("write repeated chunk");
    }
}

fn deflated_opts() -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(false)
}

#[test]
fn epub_rejects_single_entry_over_per_entry_cap() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        zw.start_file("mimetype", SimpleFileOptions::default().compression_method(CompressionMethod::Stored))
            .unwrap();
        zw.write_all(b"application/epub+zip").unwrap();

        zw.start_file("META-INF/container.xml", deflated_opts()).unwrap();
        zw.write_all(
            br#"<?xml version="1.0"?>
            <container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
              <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
            </container>"#,
        ).unwrap();

        zw.start_file("OEBPS/content.opf", deflated_opts()).unwrap();
        zw.write_all(
            br#"<?xml version="1.0"?>
            <package xmlns="http://www.idpf.org/2007/opf" version="3.0">
              <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                <dc:title>Bomb</dc:title><dc:language>en</dc:language>
              </metadata>
              <manifest>
                <item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
              </manifest>
              <spine><itemref idref="c1"/></spine>
            </package>"#,
        ).unwrap();

        // 65 MiB deflated spine XHTML (exceeds 64 MiB per-entry cap).
        zw.start_file("OEBPS/ch1.xhtml", deflated_opts()).unwrap();
        zw.write_all(b"<html><body>").unwrap();
        write_repeated(&mut zw, b' ', 65);
        zw.write_all(b"</body></html>").unwrap();
        zw.finish().unwrap();
    }

    let bytes = cursor.into_inner();
    assert!(bytes.len() < MIB, "expected high compression ratio, got {} bytes", bytes.len());
    let err = parse_epub_bytes(&bytes, "bomb.epub").expect_err("must reject 65 MiB EPUB entry");
    assert!(matches!(err, FormatError::InvalidFormat(_)), "unexpected error: {err:?}");
}

#[test]
fn epub_rejects_cumulative_entries_over_total_archive_cap() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        zw.start_file("mimetype", SimpleFileOptions::default().compression_method(CompressionMethod::Stored))
            .unwrap();
        zw.write_all(b"application/epub+zip").unwrap();

        zw.start_file("META-INF/container.xml", deflated_opts()).unwrap();
        zw.write_all(
            br#"<?xml version="1.0"?>
            <container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
              <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
            </container>"#,
        ).unwrap();

        zw.start_file("OEBPS/content.opf", deflated_opts()).unwrap();
        zw.write_all(
            br#"<?xml version="1.0"?>
            <package xmlns="http://www.idpf.org/2007/opf" version="3.0">
              <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                <dc:title>Cumulative Bomb</dc:title><dc:language>en</dc:language>
              </metadata>
              <manifest>
                <item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/>
                <item id="c2" href="c2.xhtml" media-type="application/xhtml+xml"/>
                <item id="c3" href="c3.xhtml" media-type="application/xhtml+xml"/>
                <item id="c4" href="c4.xhtml" media-type="application/xhtml+xml"/>
                <item id="c5" href="c5.xhtml" media-type="application/xhtml+xml"/>
              </manifest>
              <spine>
                <itemref idref="c1"/><itemref idref="c2"/><itemref idref="c3"/>
                <itemref idref="c4"/><itemref idref="c5"/>
              </spine>
            </package>"#,
        ).unwrap();

        // 5 x 60 MiB = 300 MiB total (> 256 MiB cumulative cap, each < 64 MiB).
        for i in 1..=5 {
            zw.start_file(format!("OEBPS/c{i}.xhtml"), deflated_opts()).unwrap();
            zw.write_all(b"<html><body>").unwrap();
            write_repeated(&mut zw, b' ', 60);
            zw.write_all(b"</body></html>").unwrap();
        }
        zw.finish().unwrap();
    }

    let bytes = cursor.into_inner();
    assert!(bytes.len() < 2 * MIB, "expected high compression ratio, got {} bytes", bytes.len());
    let err = parse_epub_bytes(&bytes, "cumulative.epub")
        .expect_err("must reject 300 MiB cumulative EPUB");
    assert!(matches!(err, FormatError::InvalidFormat(_)), "unexpected error: {err:?}");
}

#[test]
fn cbz_rejects_image_entry_over_per_entry_cap() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        zw.start_file("page001.png", deflated_opts()).unwrap();
        zw.write_all(b"\x89PNG\r\n\x1a\n").unwrap();
        write_repeated(&mut zw, 0, 65);
        zw.finish().unwrap();
    }

    let bytes = cursor.into_inner();
    assert!(bytes.len() < MIB, "expected high compression ratio, got {} bytes", bytes.len());
    let err = parse_cbz_bytes(&bytes, "bomb.cbz", None).expect_err("must reject 65 MiB CBZ page");
    assert!(matches!(err, FormatError::InvalidFormat(_)), "unexpected error: {err:?}");
    assert!(extract_cbz_cover(&bytes).is_none());
}

#[test]
fn cbz_rejects_comic_info_over_xml_cap() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        zw.start_file("ComicInfo.xml", deflated_opts()).unwrap();
        zw.write_all(b"<ComicInfo><Summary>").unwrap();
        write_repeated(&mut zw, b'a', 5);
        zw.write_all(b"</Summary></ComicInfo>").unwrap();

        zw.start_file("page001.png", deflated_opts()).unwrap();
        zw.write_all(b"\x89PNG\r\n\x1a\n").unwrap();
        zw.finish().unwrap();
    }

    let bytes = cursor.into_inner();
    let err = parse_cbz_bytes(&bytes, "xml-bomb.cbz", None)
        .expect_err("must reject 5 MiB ComicInfo.xml");
    assert!(matches!(err, FormatError::InvalidFormat(_)), "unexpected error: {err:?}");
}

#[test]
fn docx_rejects_document_xml_over_per_entry_cap() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        zw.start_file("word/document.xml", deflated_opts()).unwrap();
        zw.write_all(br#"<w:document><w:body><w:p><w:r><w:t>"#).unwrap();
        write_repeated(&mut zw, b'x', 65);
        zw.write_all(br#"</w:t></w:r></w:p></w:body></w:document>"#).unwrap();
        zw.finish().unwrap();
    }

    let bytes = cursor.into_inner();
    assert!(bytes.len() < MIB, "expected high compression ratio, got {} bytes", bytes.len());
    let err = parse_docx_bytes(&bytes, "bomb.docx").expect_err("must reject 65 MiB DOCX entry");
    assert!(matches!(err, FormatError::InvalidFormat(_)), "unexpected error: {err:?}");
}

#[test]
fn cbt_gzip_rejects_archive_over_total_cap() {
    let mut gz = GzEncoder::new(Vec::new(), Compression::best());
    write_repeated(&mut gz, 0, 257);
    let bytes = gz.finish().unwrap();
    assert!(bytes.len() < MIB, "expected high compression ratio, got {} bytes", bytes.len());
    let err = parse_cbt_bytes(&bytes, "bomb.cbt", None)
        .expect_err("must reject 257 MiB gzipped CBT archive");
    assert!(matches!(err, FormatError::InvalidFormat(_)), "unexpected error: {err:?}");
}
