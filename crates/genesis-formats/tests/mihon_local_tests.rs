//! Tests for Mihon Local Source scanning, `details.json` parsing, natural chapter
//! sorting, CBZ packing with `ComicInfo.xml`, symlink/escape rejection, backup
//! bundle serde round-trip, and deterministic SplitMix64 fuzz/property invariants.

use std::cmp::Ordering;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::Path;

use genesis_formats::{
    BookFormat, MIHON_BACKUP_SCHEMA_VERSION, MihonBackupBookCategory, MihonBackupBundle,
    MihonBackupCategory, MihonBackupChapterState, MihonBackupReaderOverride,
    MihonBackupTrackerLink, MihonSeriesStatus, extract_chapter_number, inspect_comic_archive,
    natural_chapter_cmp, pack_mihon_chapter_dir_bytes, pack_mihon_chapter_dir_to_cbz,
    parse_mihon_details_json, scan_mihon_local_source, write_cbz_file,
};
use tempfile::TempDir;

fn make_png(w: u32, h: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(33);
    v.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    v.extend_from_slice(&13u32.to_be_bytes());
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&[8, 2, 0, 0, 0]);
    v.extend_from_slice(&[0; 4]);
    v
}

#[test]
fn details_json_parses_string_numeric_extra_keys_and_missing_fields() {
    let raw_str_status = r#"{
        "title": "Dungeon Meshi",
        "author": "Ryoko Kui",
        "artist": "Ryoko Kui",
        "description": "Cooking monsters in a labyrinth.",
        "genre": ["Fantasy", "Comedy", "Seinen"],
        "status": "2",
        "_status values": ["0 = Unknown", "1 = Ongoing", "2 = Completed"]
    }"#;
    let d = parse_mihon_details_json(raw_str_status).expect("valid details.json");
    assert_eq!(d.title.as_deref(), Some("Dungeon Meshi"));
    assert_eq!(d.author.as_deref(), Some("Ryoko Kui"));
    assert_eq!(d.artist.as_deref(), Some("Ryoko Kui"));
    assert_eq!(d.description.as_deref(), Some("Cooking monsters in a labyrinth."));
    assert_eq!(d.genre, vec!["Fantasy", "Comedy", "Seinen"]);
    assert_eq!(d.status, MihonSeriesStatus::Completed);

    // Numeric status codes 0..=6 and out-of-range fallback to Unknown.
    let expected = [
        (0, MihonSeriesStatus::Unknown),
        (1, MihonSeriesStatus::Ongoing),
        (2, MihonSeriesStatus::Completed),
        (3, MihonSeriesStatus::Licensed),
        (4, MihonSeriesStatus::PublishingFinished),
        (5, MihonSeriesStatus::Cancelled),
        (6, MihonSeriesStatus::OnHiatus),
        (99, MihonSeriesStatus::Unknown),
    ];
    for (code, status) in expected {
        let j = format!(r#"{{"status": {code}}}"#);
        let parsed = parse_mihon_details_json(&j).unwrap();
        assert_eq!(parsed.status, status);
    }

    // Missing fields & unrecognized status string default cleanly.
    let minimal = parse_mihon_details_json(r#"{"status": "mystery"}"#).unwrap();
    assert_eq!(minimal.title, None);
    assert_eq!(minimal.author, None);
    assert_eq!(minimal.genre, Vec::<String>::new());
    assert_eq!(minimal.status, MihonSeriesStatus::Unknown);

    let empty_obj = parse_mihon_details_json("{}").unwrap();
    assert_eq!(empty_obj.status, MihonSeriesStatus::Unknown);

    // Malformed JSON or non-object payload returns Err.
    assert!(parse_mihon_details_json("{not valid json").is_err());
    assert!(parse_mihon_details_json("").is_err());
    assert!(parse_mihon_details_json("[1, 2, 3]").is_err());
}

#[test]
fn chapter_number_extraction_and_natural_sort() {
    assert_eq!(extract_chapter_number("Ch. 01"), Some(1.0));
    assert_eq!(extract_chapter_number("Vol. 2 Ch. 14.5"), Some(14.5));
    assert_eq!(extract_chapter_number("Chapter 10"), Some(10.0));
    assert_eq!(extract_chapter_number("003.cbz"), Some(3.0));
    assert_eq!(extract_chapter_number("Vol. 3 - 012.5.cb7"), Some(12.5));
    assert_eq!(extract_chapter_number("Oneshot"), None);

    let mut chapters = vec!["Ch 10", "Ch 2", "Ch 1", "Ch 100", "Ch 20"];
    chapters.sort_by(|a, b| natural_chapter_cmp(a, b));
    assert_eq!(chapters, vec!["Ch 1", "Ch 2", "Ch 10", "Ch 20", "Ch 100"]);
}

#[test]
fn scan_and_pack_loose_chapter_round_trips_comic_info() {
    let tmp = TempDir::new().unwrap();
    let series_dir = tmp.path().join("Delicious Dungeon");
    fs::create_dir_all(&series_dir).unwrap();

    fs::write(
        series_dir.join("details.json"),
        r#"{
            "title": "Delicious Dungeon",
            "author": "Ryoko Kui",
            "artist": "Ryoko Kui Art",
            "description": "Monster gourmet adventures.",
            "genre": ["Fantasy", "Cooking"],
            "status": "1",
            "_status values": ["0=Unknown", "1=Ongoing"]
        }"#,
    )
    .unwrap();
    fs::write(series_dir.join("cover.png"), make_png(600, 900)).unwrap();

    // Archive chapter Ch 10 (must sort AFTER Ch 2).
    let png_a = make_png(800, 1200);
    let png_b = make_png(800, 1200);
    let pages = [("001.png", png_a.as_slice()), ("002.png", png_b.as_slice())];
    write_cbz_file(&series_dir.join("Ch 10.cbz"), &pages, None).unwrap();

    // Loose image chapter directory Ch 2 with unsorted filenames.
    let loose_dir = series_dir.join("Ch 2");
    fs::create_dir_all(&loose_dir).unwrap();
    fs::write(loose_dir.join("page10.png"), make_png(700, 1000)).unwrap();
    fs::write(loose_dir.join("page2.png"), make_png(700, 1000)).unwrap();
    fs::write(loose_dir.join("page1.png"), make_png(700, 1000)).unwrap();
    fs::write(loose_dir.join("notes.txt"), b"ignore me").unwrap();

    let scanned = scan_mihon_local_source(tmp.path()).expect("scan should succeed");
    assert_eq!(scanned.len(), 1);

    let series = &scanned[0];
    assert_eq!(series.folder_name, "Delicious Dungeon");
    assert_eq!(
        series.details.as_ref().and_then(|d| d.title.as_deref()),
        Some("Delicious Dungeon")
    );
    assert_eq!(
        series.details.as_ref().map(|d| d.status),
        Some(MihonSeriesStatus::Ongoing)
    );
    assert_eq!(
        series.cover_path.as_deref().and_then(Path::file_name).and_then(|n| n.to_str()),
        Some("cover.png")
    );
    assert_eq!(series.chapters.len(), 2);

    // Ch 2 (loose) must precede Ch 10 (archive).
    assert_eq!(series.chapters[0].name, "Ch 2");
    assert!(!series.chapters[0].is_archive);
    assert_eq!(series.chapters[0].format, None);
    assert_eq!(series.chapters[0].chapter_number, Some(2.0));
    let loose_names: Vec<&str> = series.chapters[0]
        .image_paths
        .iter()
        .map(|p| p.file_name().unwrap().to_str().unwrap())
        .collect();
    assert_eq!(loose_names, vec!["page1.png", "page2.png", "page10.png"]);

    assert_eq!(series.chapters[1].name, "Ch 10");
    assert!(series.chapters[1].is_archive);
    assert_eq!(series.chapters[1].format, Some(BookFormat::Cbz));
    assert_eq!(series.chapters[1].chapter_number, Some(10.0));

    // Pack loose chapter to CBZ file and bytes; inspect back via genesis-formats.
    let out_dir = TempDir::new().unwrap();
    let packed_path = out_dir.path().join("packed").join("Ch 2.cbz");
    pack_mihon_chapter_dir_to_cbz(series, &series.chapters[0], &packed_path)
        .expect("packing loose chapter should succeed");
    let packed_bytes = pack_mihon_chapter_dir_bytes(series, &series.chapters[0])
        .expect("packing loose chapter bytes should succeed");
    assert_eq!(fs::read(&packed_path).unwrap(), packed_bytes);

    let manifest = inspect_comic_archive(&packed_path).expect("inspect packed CBZ");
    assert_eq!(manifest.page_count, 3);
    assert_eq!(manifest.pages[0].name, "page1.png");
    assert_eq!(manifest.pages[1].name, "page2.png");
    assert_eq!(manifest.pages[2].name, "page10.png");
    assert_eq!(manifest.comic_info.title.as_deref(), Some("Ch 2"));
    assert_eq!(manifest.comic_info.series.as_deref(), Some("Delicious Dungeon"));
    assert_eq!(manifest.comic_info.number.as_deref(), Some("2"));
    assert_eq!(manifest.comic_info.writer.as_deref(), Some("Ryoko Kui"));
    assert_eq!(manifest.comic_info.penciller.as_deref(), Some("Ryoko Kui Art"));
    assert_eq!(
        manifest.comic_info.summary.as_deref(),
        Some("Monster gourmet adventures.")
    );
    assert_eq!(manifest.comic_info.genre.as_deref(), Some("Fantasy, Cooking"));
    assert_eq!(manifest.comic_info.page_count, Some(3));
}

#[cfg(unix)]
#[test]
fn scan_rejects_symlink_and_escape() {
    let outside = TempDir::new().unwrap();
    let secret_dir = outside.path().join("secret");
    fs::create_dir_all(&secret_dir).unwrap();
    let secret_img = secret_dir.join("001.png");
    fs::write(&secret_img, make_png(100, 100)).unwrap();

    // Symlinked series directory escaping root.
    let root1 = TempDir::new().unwrap();
    symlink(&secret_dir, root1.path().join("EscapedSeries")).unwrap();
    assert!(scan_mihon_local_source(root1.path()).is_err());

    // Symlinked image file inside a loose chapter directory.
    let root2 = TempDir::new().unwrap();
    let ch = root2.path().join("SeriesA").join("Ch 1");
    fs::create_dir_all(&ch).unwrap();
    symlink(&secret_img, ch.join("001.png")).unwrap();
    assert!(scan_mihon_local_source(root2.path()).is_err());

    // Symlinked details.json inside series directory.
    let root3 = TempDir::new().unwrap();
    let s3 = root3.path().join("SeriesB");
    fs::create_dir_all(&s3).unwrap();
    let ext_json = outside.path().join("details.json");
    fs::write(&ext_json, "{}").unwrap();
    symlink(&ext_json, s3.join("details.json")).unwrap();
    assert!(scan_mihon_local_source(root3.path()).is_err());
}

#[test]
fn backup_bundle_round_trips_serde() {
    let bundle = MihonBackupBundle {
        schema_version: MIHON_BACKUP_SCHEMA_VERSION,
        exported_at: "2026-12-25T00:00:00Z".to_string(),
        categories: vec![MihonBackupCategory {
            id: Some(1),
            name: "Reading".to_string(),
            sort_order: 0,
            is_default: true,
        }],
        book_categories: vec![MihonBackupBookCategory {
            book_id: 42,
            category_name: "Reading".to_string(),
        }],
        chapter_states: vec![MihonBackupChapterState {
            book_id: 42,
            is_read: false,
            is_bookmarked: true,
            last_page_read: 7,
            total_pages: 24,
            scanlator: Some("Official".to_string()),
            updated_at: Some("2026-12-25T00:00:00Z".to_string()),
        }],
        tracker_links: vec![MihonBackupTrackerLink {
            book_id: 42,
            service: "anilist".to_string(),
            remote_id: "12345".to_string(),
            title: Some("Sample Series".to_string()),
            last_chapter_read: 12.5,
            total_chapters: Some(40),
            status: Some("reading".to_string()),
            score: Some(8.5),
            remote_url: Some("https://anilist.co/manga/12345".to_string()),
            updated_at: None,
        }],
        reader_overrides: vec![MihonBackupReaderOverride {
            book_id: 42,
            reading_mode: Some("manga_rtl_spread".to_string()),
            solo_cover: Some(true),
            ..Default::default()
        }],
    };
    let json = serde_json::to_string(&bundle).unwrap();
    let decoded: MihonBackupBundle = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, bundle);

    // Partial JSON defaults cleanly via #[serde(default)].
    let partial: MihonBackupBundle = serde_json::from_str("{}").unwrap();
    assert_eq!(partial.schema_version, MIHON_BACKUP_SCHEMA_VERSION);
    assert!(partial.categories.is_empty());
}

// ---------------------------------------------------------------------------
// Deterministic SplitMix64 property & fuzz test
// ---------------------------------------------------------------------------

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z ^ (z >> 31))
    }

    fn gen_ascii(&mut self, alphabet: &[u8], max_len: usize) -> String {
        let len = (self.next_u64() as usize) % (max_len + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = alphabet[(self.next_u64() as usize) % alphabet.len()];
            s.push(b as char);
        }
        s
    }
}

#[test]
fn fuzz_splitmix64_no_panics_and_order_invariants() {
    let mut rng = SplitMix64(0xCAFE_BABE_4601_0001);
    let json_alpha = b"{}[]:,\"'0123456789abcxyz_ -\\n\t.";
    let name_alpha = b"0123456789abcABC ._-:#()[]";

    for _ in 0..400 {
        let j = rng.gen_ascii(json_alpha, 64);
        let _ = parse_mihon_details_json(&j);

        let a = rng.gen_ascii(name_alpha, 20);
        let b = rng.gen_ascii(name_alpha, 20);
        let c = rng.gen_ascii(name_alpha, 20);

        let _ = extract_chapter_number(&a);

        // Reflexivity.
        assert_eq!(natural_chapter_cmp(&a, &a), Ordering::Equal);

        // Antisymmetry.
        let ab = natural_chapter_cmp(&a, &b);
        let ba = natural_chapter_cmp(&b, &a);
        assert_eq!(ab, ba.reverse(), "antisymmetry failed for {a:?} vs {b:?}");

        // Transitivity.
        let bc = natural_chapter_cmp(&b, &c);
        let ac = natural_chapter_cmp(&a, &c);
        if ab == Ordering::Less && bc == Ordering::Less {
            assert_eq!(ac, Ordering::Less, "transitivity(<) failed: {a:?}, {b:?}, {c:?}");
        }
        if ab == Ordering::Greater && bc == Ordering::Greater {
            assert_eq!(ac, Ordering::Greater, "transitivity(>) failed: {a:?}, {b:?}, {c:?}");
        }
        if ab == Ordering::Equal && bc == Ordering::Equal {
            assert_eq!(ac, Ordering::Equal, "transitivity(==) failed: {a:?}, {b:?}, {c:?}");
        }
    }
}
