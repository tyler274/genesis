//! Comprehensive tests for comic/manga archive support (`CBZ`, `CBT`, `CBR`, `CB7`),
//! `ComicInfo.xml` v2.1 parsing & XML round-trip, header-only image dimension sniffing,
//! single-page/cover extraction, CBZ writer, path-traversal rejection, and fuzz panic-freedom.

use std::io::Write;
use std::process::Command;

use genesis_formats::{
    BookFormat, ComicInfoMetadata, ComicPageMeta, FormatError, detect_format,
    extract_comic_cover, extract_comic_page, extract_cover, extract_cover_bytes,
    inspect_comic_archive, parse_bytes, parse_comic_info_xml, parse_file, render_comic_info_xml,
    sniff_image_dimensions, write_cbz_bytes, write_cbz_file,
};
use flate2::Compression;
use flate2::write::GzEncoder;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

// ---------------------------------------------------------------------------
// Synthetic image header builders (header-only, valid magic & dimensions)
// ---------------------------------------------------------------------------

fn make_png(w: u32, h: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(33);
    v.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    v.extend_from_slice(&13u32.to_be_bytes());
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&[8, 2, 0, 0, 0]); // bit depth, color type, comp, filter, interlace
    v.extend_from_slice(&[0; 4]); // placeholder CRC
    v
}

fn make_jpeg(marker: u8, w: u16, h: u16) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&[0xFF, 0xD8]); // SOI
    // APP0 JFIF segment to ensure marker skipping works.
    v.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x10]);
    v.extend_from_slice(b"JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00");
    // SOFn marker.
    v.extend_from_slice(&[0xFF, marker]);
    let seg_len: u16 = 17; // 2 + 1 + 2 + 2 + 1 + 3*3
    v.extend_from_slice(&seg_len.to_be_bytes());
    v.push(8); // precision
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&w.to_be_bytes());
    v.push(3); // components
    v.extend_from_slice(&[1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
    v.extend_from_slice(&[0xFF, 0xD9]); // EOI
    v
}

fn make_gif(sig: &[u8; 6], w: u16, h: u16) -> Vec<u8> {
    let mut v = Vec::with_capacity(14);
    v.extend_from_slice(sig);
    v.extend_from_slice(&w.to_le_bytes());
    v.extend_from_slice(&h.to_le_bytes());
    v.extend_from_slice(&[0xF0, 0x00, 0x00, 0x3B]);
    v
}

fn make_bmp_info(w: i32, h: i32) -> Vec<u8> {
    let mut v = vec![0u8; 54];
    v[0..2].copy_from_slice(b"BM");
    v[14..18].copy_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER
    v[18..22].copy_from_slice(&w.to_le_bytes());
    v[22..26].copy_from_slice(&h.to_le_bytes());
    v
}

fn make_bmp_core(w: u16, h: u16) -> Vec<u8> {
    let mut v = vec![0u8; 26];
    v[0..2].copy_from_slice(b"BM");
    v[14..18].copy_from_slice(&12u32.to_le_bytes()); // BITMAPCOREHEADER
    v[18..20].copy_from_slice(&w.to_le_bytes());
    v[20..22].copy_from_slice(&h.to_le_bytes());
    v
}

fn make_webp_vp8(w: u16, h: u16) -> Vec<u8> {
    let mut v = vec![0u8; 30];
    v[0..4].copy_from_slice(b"RIFF");
    v[4..8].copy_from_slice(&22u32.to_le_bytes());
    v[8..12].copy_from_slice(b"WEBP");
    v[12..16].copy_from_slice(b"VP8 ");
    v[16..20].copy_from_slice(&10u32.to_le_bytes());
    v[20..23].copy_from_slice(&[0x00, 0x00, 0x00]); // keyframe bit 0 == 0
    v[23..26].copy_from_slice(&[0x9D, 0x01, 0x2A]);
    v[26..28].copy_from_slice(&w.to_le_bytes());
    v[28..30].copy_from_slice(&h.to_le_bytes());
    v
}

fn make_webp_vp8l(w: u32, h: u32) -> Vec<u8> {
    let mut v = vec![0u8; 25];
    v[0..4].copy_from_slice(b"RIFF");
    v[4..8].copy_from_slice(&17u32.to_le_bytes());
    v[8..12].copy_from_slice(b"WEBP");
    v[12..16].copy_from_slice(b"VP8L");
    v[16..20].copy_from_slice(&5u32.to_le_bytes());
    v[20] = 0x2F;
    let bits = (w - 1) | ((h - 1) << 14);
    v[21..25].copy_from_slice(&bits.to_le_bytes());
    v
}

fn make_webp_vp8x(w: u32, h: u32) -> Vec<u8> {
    let mut v = vec![0u8; 30];
    v[0..4].copy_from_slice(b"RIFF");
    v[4..8].copy_from_slice(&22u32.to_le_bytes());
    v[8..12].copy_from_slice(b"WEBP");
    v[12..16].copy_from_slice(b"VP8X");
    v[16..20].copy_from_slice(&10u32.to_le_bytes());
    let wm1 = w - 1;
    let hm1 = h - 1;
    v[24] = (wm1 & 0xFF) as u8;
    v[25] = ((wm1 >> 8) & 0xFF) as u8;
    v[26] = ((wm1 >> 16) & 0xFF) as u8;
    v[27] = (hm1 & 0xFF) as u8;
    v[28] = ((hm1 >> 8) & 0xFF) as u8;
    v[29] = ((hm1 >> 16) & 0xFF) as u8;
    v
}

// ---------------------------------------------------------------------------
// Synthetic TAR / ZIP builders
// ---------------------------------------------------------------------------

fn write_tar_header(name: &str, size: usize, typeflag: u8) -> [u8; 512] {
    let mut h = [0u8; 512];
    let name_bytes = name.as_bytes();
    let copy_len = name_bytes.len().min(100);
    h[..copy_len].copy_from_slice(&name_bytes[..copy_len]);
    h[100..107].copy_from_slice(b"0000644");
    h[108..115].copy_from_slice(b"0001000");
    h[116..123].copy_from_slice(b"0001000");
    let size_oct = format!("{size:011o}");
    h[124..135].copy_from_slice(size_oct.as_bytes());
    h[136..147].copy_from_slice(b"00000000000");
    h[148..156].copy_from_slice(b"        ");
    h[156] = typeflag;
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    let cksum: u32 = h.iter().map(|&b| u32::from(b)).sum();
    let cksum_str = format!("{cksum:06o}\0 ");
    h[148..156].copy_from_slice(cksum_str.as_bytes());
    h
}

fn build_tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in entries {
        out.extend_from_slice(&write_tar_header(name, data.len(), b'0'));
        out.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            out.extend(std::iter::repeat_n(0u8, 512 - rem));
        }
    }
    // Two trailing zero blocks.
    out.extend(std::iter::repeat_n(0u8, 1024));
    out
}

fn build_pax_tar(long_path: &str, data: &[u8]) -> Vec<u8> {
    let mut kv = format!("path={long_path}\n");
    // Exact PAX record length prefix iteration.
    let mut total_len = kv.len() + 2;
    loop {
        let candidate = format!("{total_len} {kv}");
        if candidate.len() == total_len {
            kv = candidate;
            break;
        }
        total_len = candidate.len();
    }
    let mut out = Vec::new();
    let pax_bytes = kv.as_bytes();
    out.extend_from_slice(&write_tar_header("PaxHeaders/entry", pax_bytes.len(), b'x'));
    out.extend_from_slice(pax_bytes);
    let rem = pax_bytes.len() % 512;
    if rem != 0 {
        out.extend(std::iter::repeat_n(0u8, 512 - rem));
    }
    out.extend_from_slice(&write_tar_header("fallback.bin", data.len(), b'0'));
    out.extend_from_slice(data);
    let rem = data.len() % 512;
    if rem != 0 {
        out.extend(std::iter::repeat_n(0u8, 512 - rem));
    }
    out.extend(std::iter::repeat_n(0u8, 1024));
    out
}

fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw).unwrap();
    enc.finish().unwrap()
}

fn build_raw_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cur = std::io::Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cur);
        let opts = SimpleFileOptions::default();
        for (name, data) in entries {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }
    cur.into_inner()
}

// ---------------------------------------------------------------------------
// 1. ComicInfo.xml v2.1 parse & XML round-trip tests
// ---------------------------------------------------------------------------

#[test]
fn comic_info_v21_full_roundtrip_and_escaping() {
    let original = ComicInfoMetadata {
        title: Some("Blade & Blossom <\"Special\">".into()),
        series: Some("Star Vagabonds".into()),
        number: Some("12.5".into()),
        volume: Some(3),
        count: Some(24),
        summary: Some("A tale of tea & swords <beyond> \"destiny\".".into()),
        notes: Some("Scanned from tankobon 'A'.".into()),
        year: Some(2024),
        month: Some(7),
        day: Some(19),
        writer: Some("Akira Sato, Maya Lin".into()),
        penciller: Some("Maya Lin".into()),
        inker: Some("Kenji Mori".into()),
        colorist: Some("Elena Cruz".into()),
        letterer: Some("Samira Patel".into()),
        cover_artist: Some("Akira Sato".into()),
        editor: Some("Hana Ito".into()),
        translator: Some("David Kim".into()),
        publisher: Some("Cloud Press".into()),
        imprint: Some("Nocturne".into()),
        genre: Some("Sci-Fi, Action".into()),
        tags: Some("mecha, space".into()),
        web: Some("https://example.com/series?a=1&b=2".into()),
        page_count: Some(3),
        language_iso: Some("ja".into()),
        format: Some("Manga".into()),
        black_and_white: Some("Yes".into()),
        manga: Some("YesAndRightToLeft".into()),
        characters: Some("Kaito, Rin".into()),
        teams: Some("Astra Squad".into()),
        locations: Some("Neo Kyoto".into()),
        story_arc: Some("Eclipse".into()),
        story_arc_number: Some("2".into()),
        age_rating: Some("Teen".into()),
        pages: vec![
            ComicPageMeta {
                image: 0,
                page_type: "Story".into(),
                double_page: false,
                image_width: Some(800),
                image_height: Some(1200),
                bookmark: Some("Opening <\"Act I\">".into()),
            },
            ComicPageMeta {
                image: 1,
                page_type: "FrontCover".into(),
                double_page: false,
                image_width: Some(900),
                image_height: Some(1350),
                bookmark: None,
            },
            ComicPageMeta {
                image: 2,
                page_type: "DoublePage".into(),
                double_page: true,
                image_width: Some(2400),
                image_height: Some(1200),
                bookmark: Some("Splash & Finale".into()),
            },
        ],
    };

    assert!(original.is_manga());
    assert_eq!(original.reading_direction(), "rtl");
    assert_eq!(
        original.creators(),
        vec![
            "Akira Sato",
            "Maya Lin",
            "Kenji Mori",
            "Elena Cruz",
            "Samira Patel",
            "David Kim",
        ]
    );

    let xml = render_comic_info_xml(&original);
    assert!(xml.contains("&amp;"));
    assert!(xml.contains("&lt;"));
    assert!(xml.contains("&gt;"));
    assert!(xml.contains("&quot;"));
    assert!(xml.contains("&apos;"));

    let reparsed = parse_comic_info_xml(xml.as_bytes());
    assert_eq!(reparsed, original);
    assert!(reparsed.is_manga());
    assert_eq!(reparsed.reading_direction(), "rtl");

    let ltr = ComicInfoMetadata {
        manga: Some("No".into()),
        ..Default::default()
    };
    assert!(!ltr.is_manga());
    assert_eq!(ltr.reading_direction(), "ltr");

    let yes_manga = ComicInfoMetadata {
        manga: Some("yes".into()),
        ..Default::default()
    };
    assert!(yes_manga.is_manga());
    assert_eq!(yes_manga.reading_direction(), "rtl");

    // Malformed XML must return default without panicking.
    let bad = parse_comic_info_xml(b"<ComicInfo><Title>unclosed");
    assert_eq!(bad, ComicInfoMetadata::default());
}

// ---------------------------------------------------------------------------
// 2. Header-only image dimension sniffer tests
// ---------------------------------------------------------------------------

#[test]
fn sniff_image_dimensions_all_supported_formats() {
    assert_eq!(sniff_image_dimensions(&make_png(1234, 5678)), Some((1234, 5678)));
    assert_eq!(sniff_image_dimensions(&make_jpeg(0xC0, 800, 1200)), Some((800, 1200)));
    assert_eq!(sniff_image_dimensions(&make_jpeg(0xC1, 640, 480)), Some((640, 480)));
    assert_eq!(sniff_image_dimensions(&make_jpeg(0xC2, 1920, 1080)), Some((1920, 1080)));
    assert_eq!(sniff_image_dimensions(&make_jpeg(0xC3, 320, 240)), Some((320, 240)));
    assert_eq!(sniff_image_dimensions(&make_gif(b"GIF87a", 500, 700)), Some((500, 700)));
    assert_eq!(sniff_image_dimensions(&make_gif(b"GIF89a", 1024, 768)), Some((1024, 768)));
    assert_eq!(sniff_image_dimensions(&make_bmp_info(640, 480)), Some((640, 480)));
    // Top-down BMP uses negative height.
    assert_eq!(sniff_image_dimensions(&make_bmp_info(640, -480)), Some((640, 480)));
    assert_eq!(sniff_image_dimensions(&make_bmp_core(320, 200)), Some((320, 200)));
    assert_eq!(sniff_image_dimensions(&make_webp_vp8(1080, 1620)), Some((1080, 1620)));
    assert_eq!(sniff_image_dimensions(&make_webp_vp8l(900, 1400)), Some((900, 1400)));
    assert_eq!(sniff_image_dimensions(&make_webp_vp8x(4096, 2048)), Some((4096, 2048)));
}

#[test]
fn sniff_image_dimensions_rejects_zero_truncated_and_fuzz_inputs() {
    assert_eq!(sniff_image_dimensions(&make_png(0, 100)), None);
    assert_eq!(sniff_image_dimensions(&make_png(100, 0)), None);
    assert_eq!(sniff_image_dimensions(&make_jpeg(0xC0, 0, 100)), None);
    assert_eq!(sniff_image_dimensions(&make_gif(b"GIF89a", 0, 10)), None);
    assert_eq!(sniff_image_dimensions(&make_bmp_info(0, 100)), None);
    assert_eq!(sniff_image_dimensions(&make_bmp_info(-5, 100)), None);
    assert_eq!(sniff_image_dimensions(&make_bmp_info(100, 0)), None);

    // Every truncation prefix of valid headers must never panic and returns None.
    let samples = [
        make_png(800, 600),
        make_jpeg(0xC0, 800, 600),
        make_webp_vp8(800, 600),
        make_webp_vp8l(800, 600),
        make_webp_vp8x(800, 600),
        make_gif(b"GIF89a", 800, 600),
        make_bmp_info(800, 600),
        make_bmp_core(800, 600),
    ];
    for sample in samples {
        for cut in 0..sample.len() {
            let _ = sniff_image_dimensions(&sample[..cut]);
        }
    }

    let junk: &[&[u8]] = &[
        b"",
        b"\x89PNG\r\n\x1a\n",
        b"\xFF\xD8\xFF\xE0\x00\x01", // invalid JPEG length < 2
        b"\xFF\xD8\xFF\xC0\x00\x03\x08", // truncated SOF0
        b"\xFF\xD8\xFF\xD9",
        b"\xFF\xD8\xFF\xDA",
        b"RIFF\x00\x00\x00\x00WEBP",
        b"RIFF\x00\x00\x00\x00WEBPVP8L\x05\x00\x00\x00\x00\x00\x00\x00\x00",
        b"GIF89a\x00\x00",
        b"BM\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x28\x00\x00\x00",
    ];
    for input in junk {
        assert_eq!(sniff_image_dimensions(input), None);
    }
}

// ---------------------------------------------------------------------------
// 3. CBZ writer -> inspect -> extract_page -> extract_cover round-trip
// ---------------------------------------------------------------------------

#[test]
fn cbz_writer_manifest_page_and_cover_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let cbz_path = dir.path().join("manga.cbz");

    let p0 = make_png(800, 1200);
    let p1_cover = make_jpeg(0xC2, 900, 1350);
    let p2_spread = make_webp_vp8l(2400, 1200); // landscape -> auto is_double_page!

    let info = ComicInfoMetadata {
        title: Some("Skyline Echoes".into()),
        series: Some("Skyline".into()),
        number: Some("1".into()),
        writer: Some("Ren Tanaka".into()),
        manga: Some("YesAndRightToLeft".into()),
        language_iso: Some("ja".into()),
        pages: vec![
            ComicPageMeta {
                image: 1,
                page_type: "FrontCover".into(),
                double_page: false,
                image_width: None,
                image_height: None,
                bookmark: Some("Cover".into()),
            },
        ],
        ..Default::default()
    };

    // Intentionally pass out of natural order: page10 before page2.
    write_cbz_file(
        &cbz_path,
        &[
            ("page10.webp", &p2_spread),
            ("page1.png", &p0),
            ("page2.jpg", &p1_cover),
        ],
        Some(&info),
    )
    .unwrap();

    let manifest = inspect_comic_archive(&cbz_path).unwrap();
    assert_eq!(manifest.format, "CBZ");
    assert!(manifest.is_manga);
    assert_eq!(manifest.reading_direction, "rtl");
    assert_eq!(manifest.page_count, 3);
    assert_eq!(manifest.comic_info.title.as_deref(), Some("Skyline Echoes"));

    // Verify natural sort + header-sniffed dims + auto double page.
    assert_eq!(manifest.pages[0].name, "page1.png");
    assert_eq!(manifest.pages[0].mime, "image/png");
    assert_eq!((manifest.pages[0].width, manifest.pages[0].height), (Some(800), Some(1200)));
    assert!(!manifest.pages[0].is_double_page);

    assert_eq!(manifest.pages[1].name, "page2.jpg");
    assert_eq!(manifest.pages[1].mime, "image/jpeg");
    assert_eq!((manifest.pages[1].width, manifest.pages[1].height), (Some(900), Some(1350)));
    assert_eq!(manifest.pages[1].page_type.as_deref(), Some("FrontCover"));
    assert_eq!(manifest.pages[1].bookmark.as_deref(), Some("Cover"));
    assert!(!manifest.pages[1].is_double_page);

    assert_eq!(manifest.pages[2].name, "page10.webp");
    assert_eq!(manifest.pages[2].mime, "image/webp");
    assert_eq!((manifest.pages[2].width, manifest.pages[2].height), (Some(2400), Some(1200)));
    assert!(manifest.pages[2].is_double_page);

    // Single-page extraction.
    let (m0, b0) = extract_comic_page(&cbz_path, 0).unwrap();
    assert_eq!(m0, "image/png");
    assert_eq!(b0, p0);
    let (m2, b2) = extract_comic_page(&cbz_path, 2).unwrap();
    assert_eq!(m2, "image/webp");
    assert_eq!(b2, p2_spread);
    assert!(extract_comic_page(&cbz_path, 99).is_err());

    // Cover extraction must honor ComicInfo FrontCover (index 1, NOT index 0!).
    let (cm, cb) = extract_comic_cover(&cbz_path).expect("cover");
    assert_eq!(cm, "image/jpeg");
    assert_eq!(cb, p1_cover);

    let (cm2, cb2) = extract_cover(&cbz_path).unwrap().expect("extract_cover");
    assert_eq!(cm2, "image/jpeg");
    assert_eq!(cb2, p1_cover);

    let doc = parse_file(&cbz_path, None).unwrap();
    assert_eq!(doc.title, "Skyline Echoes");
    assert_eq!(doc.cover_image, Some(("image/jpeg".into(), p1_cover)));
}

#[test]
fn cbz_ignores_macosx_and_dot_underscore_entries() {
    let p0 = make_png(400, 600);
    let zip = build_raw_zip(&[
        ("__MACOSX/._page1.png", b"junk"),
        ("._hidden.jpg", b"junk"),
        ("page1.png", &p0),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clean.cbz");
    std::fs::write(&path, &zip).unwrap();
    let m = inspect_comic_archive(&path).unwrap();
    assert_eq!(m.page_count, 1);
    assert_eq!(m.pages[0].name, "page1.png");
}

// ---------------------------------------------------------------------------
// 4. CBT (uncompressed TAR + PAX + gzipped TAR) & malformed fuzz tests
// ---------------------------------------------------------------------------

#[test]
fn cbt_uncompressed_and_gzipped_tar_roundtrip() {
    let p0 = make_gif(b"GIF89a", 600, 900);
    let p1 = make_bmp_info(1600, 800); // landscape -> double page
    let info = ComicInfoMetadata {
        title: Some("Tar Chronicle".into()),
        writer: Some("Jun Lee".into()),
        manga: Some("Yes".into()),
        pages: vec![ComicPageMeta {
            image: 1,
            page_type: "FrontCover".into(),
            double_page: false,
            image_width: None,
            image_height: None,
            bookmark: None,
        }],
        ..Default::default()
    };
    let xml = render_comic_info_xml(&info);
    let tar = build_tar(&[
        ("ComicInfo.xml", xml.as_bytes()),
        ("page10.bmp", &p1),
        ("page2.gif", &p0),
    ]);
    let tgz = gzip_bytes(&tar);

    assert_eq!(detect_format(None, &tar), Some(BookFormat::Cbt));
    assert_eq!(detect_format(None, &tgz), Some(BookFormat::Cbt));

    let dir = tempfile::tempdir().unwrap();
    for (fname, data) in [("issue.cbt", &tar), ("issue_gz.cbt", &tgz)] {
        let path = dir.path().join(fname);
        std::fs::write(&path, data).unwrap();

        let manifest = inspect_comic_archive(&path).unwrap();
        assert_eq!(manifest.format, "CBT");
        assert!(manifest.is_manga);
        assert_eq!(manifest.reading_direction, "rtl");
        assert_eq!(manifest.page_count, 2);
        assert_eq!(manifest.pages[0].name, "page2.gif");
        assert_eq!((manifest.pages[0].width, manifest.pages[0].height), (Some(600), Some(900)));
        assert!(!manifest.pages[0].is_double_page);
        assert_eq!(manifest.pages[1].name, "page10.bmp");
        assert_eq!((manifest.pages[1].width, manifest.pages[1].height), (Some(1600), Some(800)));
        assert!(manifest.pages[1].is_double_page);

        let (m0, b0) = extract_comic_page(&path, 0).unwrap();
        assert_eq!(m0, "image/gif");
        assert_eq!(b0, p0);

        let (cm, cb) = extract_comic_cover(&path).expect("cover");
        assert_eq!(cm, "image/bmp");
        assert_eq!(cb, p1);

        let (cm2, cb2) = extract_cover_bytes(data, BookFormat::Cbt)
            .unwrap()
            .expect("cover bytes");
        assert_eq!(cm2, "image/bmp");
        assert_eq!(cb2, p1);

        let doc = parse_bytes(data, BookFormat::Cbt, fname, None).unwrap();
        assert_eq!(doc.title, "Tar Chronicle");
        assert_eq!(doc.authors, vec!["Jun Lee"]);
    }
}

#[test]
fn cbt_pax_extended_path_header() {
    let img = make_png(300, 400);
    let long_name = format!("{}/page_001.png", "very_long_series_directory_name".repeat(4));
    let tar = build_pax_tar(&long_name, &img);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pax.cbt");
    std::fs::write(&path, &tar).unwrap();
    let m = inspect_comic_archive(&path).unwrap();
    assert_eq!(m.page_count, 1);
    assert_eq!(m.pages[0].name, long_name);
    let (_, data) = extract_comic_page(&path, 0).unwrap();
    assert_eq!(data, img);
}

#[test]
fn malformed_tar_and_zip_never_panic() {
    let dir = tempfile::tempdir().unwrap();
    let mut bad_cksum_tar = build_tar(&[("a.png", b"data")]);
    bad_cksum_tar[10] ^= 0xFF;

    let mut truncated_tar = build_tar(&[("a.png", &[1u8; 2000])]);
    truncated_tar.truncate(700);

    let fuzz_cbt: &[&[u8]] = &[
        b"",
        b"\x1f\x8b\x08\x00\x00\x00\x00\x00corrupt",
        &[0u8; 1024],
        &[0xFFu8; 600],
        &bad_cksum_tar,
        &truncated_tar,
    ];
    for (idx, payload) in fuzz_cbt.iter().enumerate() {
        let p = dir.path().join(format!("fuzz_{idx}.cbt"));
        std::fs::write(&p, payload).unwrap();
        let _ = inspect_comic_archive(&p);
        let _ = extract_comic_page(&p, 0);
        let _ = extract_comic_cover(&p);
        let _ = parse_bytes(payload, BookFormat::Cbt, "fuzz.cbt", None);
    }

    let fuzz_cbz: &[&[u8]] = &[b"", b"PK\x03\x04broken", &[0x50, 0x4B, 0x05, 0x06]];
    for (idx, payload) in fuzz_cbz.iter().enumerate() {
        let p = dir.path().join(format!("fuzz_{idx}.cbz"));
        std::fs::write(&p, payload).unwrap();
        let _ = inspect_comic_archive(&p);
        let _ = extract_comic_page(&p, 0);
        let _ = extract_comic_cover(&p);
        let _ = parse_bytes(payload, BookFormat::Cbz, "fuzz.cbz", None);
    }
}

// ---------------------------------------------------------------------------
// 5. Magic byte detection + CBR/CB7 integration
// ---------------------------------------------------------------------------

#[test]
fn detect_format_recognizes_comic_magic_bytes() {
    assert_eq!(detect_format(None, b"Rar!\x1a\x07\x01\x00"), Some(BookFormat::Cbr));
    assert_eq!(
        detect_format(None, &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0x00, 0x04]),
        Some(BookFormat::Cb7)
    );
    assert_eq!(BookFormat::from_extension("cbt"), Some(BookFormat::Cbt));
    assert_eq!(BookFormat::from_extension("cbr"), Some(BookFormat::Cbr));
    assert_eq!(BookFormat::from_extension("cb7"), Some(BookFormat::Cb7));
}

#[test]
fn cb7_roundtrip_if_7z_installed_otherwise_clean_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let img = make_png(640, 960);
    let src_img = dir.path().join("page1.png");
    std::fs::write(&src_img, &img).unwrap();
    let cb7_path = dir.path().join("issue.cb7");

    let has_7z = Command::new("7z")
        .args(["a", "-t7z"])
        .arg(&cb7_path)
        .arg(&src_img)
        .output()
        .is_ok_and(|o| o.status.success());

    if has_7z {
        let m = inspect_comic_archive(&cb7_path).unwrap();
        assert_eq!(m.format, "CB7");
        assert_eq!(m.page_count, 1);
        assert_eq!(m.pages[0].name, "page1.png");
        assert_eq!((m.pages[0].width, m.pages[0].height), (Some(640), Some(960)));
        let (mime, data) = extract_comic_page(&cb7_path, 0).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(data, img);
        let (cm, cb) = extract_comic_cover(&cb7_path).expect("cb7 cover");
        assert_eq!(cm, "image/png");
        assert_eq!(cb, img);
    } else {
        // Verify clean structured error if tool is absent.
        let fake = [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0x00, 0x04];
        std::fs::write(&cb7_path, fake).unwrap();
        let err = inspect_comic_archive(&cb7_path).unwrap_err();
        assert!(matches!(err, FormatError::UnsupportedFormat(_)));
    }
}

// ---------------------------------------------------------------------------
// 6. Path traversal rejection in CBZ, CBT, and CBZ writer
// ---------------------------------------------------------------------------

#[test]
fn path_traversal_rejected_in_writer_cbz_and_cbt() {
    let img = make_png(100, 100);
    for bad_name in ["../evil.png", "sub/../../evil.png", "/etc/passwd.png", "C:\\evil.png", "a\0b.png"] {
        let err = write_cbz_bytes(&[(bad_name, &img)], None).unwrap_err();
        assert!(
            matches!(err, FormatError::InvalidFormat(_)),
            "expected traversal error for `{bad_name}`, got {err:?}"
        );
    }

    let dir = tempfile::tempdir().unwrap();

    // Malicious CBZ.
    let bad_cbz = build_raw_zip(&[("../escape.png", &img)]);
    let cbz_path = dir.path().join("bad.cbz");
    std::fs::write(&cbz_path, &bad_cbz).unwrap();
    assert!(matches!(
        inspect_comic_archive(&cbz_path),
        Err(FormatError::InvalidFormat(_))
    ));
    assert!(matches!(
        parse_bytes(&bad_cbz, BookFormat::Cbz, "bad.cbz", None),
        Err(FormatError::InvalidFormat(_))
    ));

    // Malicious CBT.
    let bad_cbt = build_tar(&[("../escape.png", &img)]);
    let cbt_path = dir.path().join("bad.cbt");
    std::fs::write(&cbt_path, &bad_cbt).unwrap();
    assert!(matches!(
        inspect_comic_archive(&cbt_path),
        Err(FormatError::InvalidFormat(_))
    ));
    assert!(matches!(
        parse_bytes(&bad_cbt, BookFormat::Cbt, "bad.cbt", None),
        Err(FormatError::InvalidFormat(_))
    ));
}
