#![deny(warnings)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use genesis_db::{CustomColumnValue, Library, NewBook, library_uuid};
use genesis_devices::{
    ClippingKind, KindleClipping, PortableAnnotation, export_openaudible_library,
    export_portable_archive, export_to_kindle, flatten_chapters, format_my_clippings,
    import_from_kindle, import_openaudible_library, import_portable_archive,
    load_imported_clippings, load_portable_annotations, load_stored_oa_meta, parse_books_json_file,
    parse_my_clippings,
};
use genesis_reader::{AnchorStore, Edition, MARK_SCHEMA_VERSION, ReadingMark};
use tempfile::TempDir;

#[tokio::test]
async fn openaudible_import_export_reimport_preserves_exact_position_and_metadata() {
    let oa_src = TempDir::new().unwrap();
    let lib1_dir = TempDir::new().unwrap();
    let oa_export = TempDir::new().unwrap();
    let lib2_dir = TempDir::new().unwrap();
    let state_dir = TempDir::new().unwrap();

    fs::create_dir_all(oa_src.path().join("art")).unwrap();
    fs::create_dir_all(oa_src.path().join("books")).unwrap();

    let cover_bytes = b"\xFF\xD8\xFF\xE0FAKECOVER\xFF\xD9";
    let audio_bytes = b"FAKE_M4B_AUDIO_BYTES_1234567890";
    fs::write(oa_src.path().join("art/Dune.jpg"), cover_bytes).unwrap();
    fs::write(oa_src.path().join("books/Dune.m4b"), audio_bytes).unwrap();

    let books_json = serde_json::json!([
        {
            "title": "Dune (Unabridged)",
            "author": "Frank Herbert",
            "narrated_by": "Scott Brick, Orlagh Cassidy",
            "publisher": "Macmillan Audio",
            "duration": "21:02:00",
            "seconds": 75720,
            "asin": "B002V1OF70",
            "product_id": "BK_MACM_000123",
            "key": "BK_MACM_000123",
            "rating_average": "4.725",
            "rating_count": "42000",
            "series_name": "Dune Chronicles",
            "series_sequence": "1",
            "genre": "Science Fiction & Fantasy:Science Fiction:Classics",
            "language": "english",
            "summary": "<p>Set on the desert planet Arrakis.</p>",
            "filename": "Dune",
            "files": [{ "path": "Dune.jpg", "kind": "image", "type": "ART" }],
            "playback_position_ms": 1234567,
            "chapters": [
                {
                    "title": "Book One: Dune",
                    "start_offset_ms": 0,
                    "length_ms": 5000,
                    "start_offset_sec": 0,
                    "chapters": [
                        {
                            "title": "Chapter 1",
                            "start_offset_ms": 5000,
                            "length_ms": 1800000,
                            "start_offset_sec": 5
                        },
                        {
                            "title": "Chapter 2",
                            "start_offset_ms": 1805000,
                            "length_ms": 1500000,
                            "start_offset_sec": 1805
                        }
                    ]
                }
            ]
        }
    ]);
    fs::write(
        oa_src.path().join("books.json"),
        serde_json::to_vec_pretty(&books_json).unwrap(),
    )
    .unwrap();

    // 1. Import into lib1
    let lib1 = Library::create(lib1_dir.path()).await.unwrap();
    let mut store1 = AnchorStore::open(state_dir.path().join("anchors1.json")).unwrap();
    let imp1 = import_openaudible_library(oa_src.path(), &lib1, &mut store1)
        .await
        .unwrap();
    assert_eq!(imp1.books_imported, 1);
    assert_eq!(imp1.covers_imported, 1);
    assert_eq!(imp1.audio_files_imported, 1);
    assert_eq!(imp1.chapters_flattened, 3);
    assert_eq!(imp1.positions_restored, 1);

    let lib1_uuid = library_uuid(&lib1).await.unwrap();
    let b1 = lib1.list_books().await.unwrap().pop().unwrap();
    let b1_uuid = b1.uuid.clone().unwrap();
    assert_eq!(b1.title, "Dune (Unabridged)");
    assert_eq!(b1.series.as_deref(), Some("Dune Chronicles"));
    assert_eq!(b1.rating, Some(9)); // round(4.725 * 2) = 9
    assert_eq!(
        b1.identifiers.get("narrator").map(String::as_str),
        Some("Scott Brick, Orlagh Cassidy")
    );
    let mark1 = store1.latest_for_book(&lib1_uuid, &b1_uuid).unwrap();
    assert_eq!(mark1.offset_ms, 1234567);

    // 2. Export to OpenAudible directory
    let exp = export_openaudible_library(&lib1, &store1, oa_export.path())
        .await
        .unwrap();
    assert_eq!(exp.books_exported, 1);
    assert_eq!(exp.covers_exported, 1);
    assert_eq!(exp.audio_files_exported, 1);
    assert_eq!(exp.positions_exported, 1);
    assert!(exp.books_json_path.is_file());

    // 3. Re-import into fresh lib2 + fresh AnchorStore
    let lib2 = Library::create(lib2_dir.path()).await.unwrap();
    let mut store2 = AnchorStore::open(state_dir.path().join("anchors2.json")).unwrap();
    let imp2 = import_openaudible_library(oa_export.path(), &lib2, &mut store2)
        .await
        .unwrap();
    assert_eq!(imp2.books_imported, 1);
    assert_eq!(imp2.covers_imported, 1);
    assert_eq!(imp2.audio_files_imported, 1);
    assert_eq!(imp2.chapters_flattened, 3);
    assert_eq!(imp2.positions_restored, 1);

    let lib2_uuid = library_uuid(&lib2).await.unwrap();
    let b2 = lib2.list_books().await.unwrap().pop().unwrap();
    let b2_uuid = b2.uuid.clone().unwrap();
    assert_eq!(b2.title, b1.title);
    assert_eq!(b2.authors, b1.authors);
    assert_eq!(b2.series, b1.series);
    assert_eq!(b2.identifiers.get("asin"), b1.identifiers.get("asin"));
    assert_eq!(lib2.get_cover_bytes(b2.id).await.unwrap().unwrap(), cover_bytes);
    assert_eq!(fs::read(&b2.formats[0].path).unwrap(), audio_bytes);

    let mark2 = store2.latest_for_book(&lib2_uuid, &b2_uuid).unwrap();
    assert_eq!(mark2.offset_ms, mark1.offset_ms);
    assert_eq!(mark2.source_anchor, mark1.source_anchor);
    assert_eq!(mark2.recording_sha256, mark1.recording_sha256);
    assert_eq!(mark2.edition, mark1.edition);

    let stored_meta = load_stored_oa_meta(&lib2, &b2_uuid).await.unwrap();
    assert_eq!(stored_meta.flattened_chapters.len(), 3);
    assert_eq!(stored_meta.rating_average, Some(4.725));
}

#[test]
#[ignore]
fn openaudible_real_library_readonly() {
    let books_json = Path::new("/home/luluco/Documents/Books/OpenAudible/books.json");
    assert!(
        books_json.is_file(),
        "real OpenAudible books.json not found at {}",
        books_json.display()
    );
    let books = parse_books_json_file(books_json).expect("failed to parse real OpenAudible books.json");
    assert!(!books.is_empty(), "expected non-empty OpenAudible library");

    let mut total_chapters = 0usize;
    let mut nested_books = 0usize;
    let mut max_depth = 0usize;
    for book in &books {
        let flat = flatten_chapters(&book.chapters);
        total_chapters += flat.len();
        if let Some(d) = flat.iter().map(|c| c.depth).max() {
            if d > 0 {
                nested_books += 1;
            }
            if d > max_depth {
                max_depth = d;
            }
        }
    }
    println!(
        "OPENAUDIBLE_REAL_LIBRARY_OK books={} total_flattened_chapters={} nested_books={} max_chapter_depth={}",
        books.len(),
        total_chapters,
        nested_books,
        max_depth
    );
}

#[test]
fn my_clippings_parser_and_writer_roundtrip() {
    let sample = "\u{feff}American Gods (Full Cast) (Neil Gaiman)\r\n\
- Your Highlight on page 42 | location 612-615 | Added on Thursday, December 24, 2026 8:00:00 PM\r\n\
\r\n\
What I say is, a town isn't a town without a bookstore.\r\n\
==========\r\n\
American Gods (Full Cast) (Neil Gaiman)\r\n\
- Your Note on page 42 | location 615 | Added on Thursday, December 24, 2026 8:01:00 PM\r\n\
\r\n\
Great opening theme\r\n\
for chapter two.\r\n\
==========\r\n\
Dune (Frank Herbert)\r\n\
- Your Bookmark at location 901 | Added on Thursday, December 24, 2026 8:05:00 PM\r\n\
\r\n\
==========\r\n";

    let parsed = parse_my_clippings(sample);
    assert_eq!(parsed.len(), 3);
    assert_eq!(parsed[0].title, "American Gods (Full Cast)");
    assert_eq!(parsed[0].author, "Neil Gaiman");
    assert_eq!(parsed[0].kind, ClippingKind::Highlight);
    assert_eq!(parsed[0].page.as_deref(), Some("42"));
    assert_eq!(parsed[0].location.as_deref(), Some("612-615"));

    assert_eq!(parsed[1].kind, ClippingKind::Note);
    assert!(parsed[1].body.contains("Great opening theme\nfor chapter two."));

    assert_eq!(parsed[2].kind, ClippingKind::Bookmark);
    assert_eq!(parsed[2].location.as_deref(), Some("901"));
    assert!(parsed[2].body.is_empty());

    let formatted = format_my_clippings(&parsed);
    let reparsed = parse_my_clippings(&formatted);
    assert_eq!(reparsed, parsed);
}

#[tokio::test]
async fn kindle_export_and_reimport_preserves_position_and_clippings() {
    let lib1_dir = TempDir::new().unwrap();
    let kindle_dir = TempDir::new().unwrap();
    let lib2_dir = TempDir::new().unwrap();
    let state_dir = TempDir::new().unwrap();

    let lib1 = Library::create(lib1_dir.path()).await.unwrap();
    let lib1_uuid = library_uuid(&lib1).await.unwrap();
    let b1 = lib1
        .add_book(NewBook {
            title: "The Left Hand of Darkness".into(),
            authors: vec!["Ursula K. Le Guin".into()],
            tags: vec!["sci-fi".into()],
            series: Some("Hainish".into()),
            series_index: Some(4.0),
            ..Default::default()
        })
        .await
        .unwrap();
    let b1_uuid = b1.uuid.clone().unwrap();
    lib1.attach_format_bytes(b1.id, "TXT", b"Light is the left hand of darkness.", true)
        .await
        .unwrap();

    let mut store1 = AnchorStore::open(state_dir.path().join("k1.json")).unwrap();
    store1
        .record_mark(ReadingMark {
            schema_version: MARK_SCHEMA_VERSION,
            library_uuid: lib1_uuid.clone(),
            book_uuid: b1_uuid.clone(),
            edition: Edition::Faithful,
            recording_sha256: "abc123sha".into(),
            source_anchor: "ch:2:p:7".into(),
            offset_ms: 420_500,
            updated_at_ms: 1_766_600_000_000,
        })
        .unwrap();
    store1.save().unwrap();

    let clips = vec![KindleClipping {
        title: "The Left Hand of Darkness".into(),
        author: "Ursula K. Le Guin".into(),
        kind: ClippingKind::Highlight,
        page: Some("88".into()),
        location: Some("1204-1208".into()),
        added_on: Some("Thursday, December 24, 2026".into()),
        body: "Truth is a matter of the imagination.".into(),
    }];

    let exp = export_to_kindle(&lib1, &store1, &clips, kindle_dir.path())
        .await
        .unwrap();
    assert_eq!(exp.books_exported, 1);
    assert_eq!(exp.positions_written, 1);
    assert_eq!(exp.clippings_written, 1);
    assert!(
        kindle_dir
            .path()
            .join("documents/Ursula K. Le Guin/The Left Hand of Darkness.txt")
            .is_file()
    );
    assert!(
        kindle_dir
            .path()
            .join("documents/Ursula K. Le Guin/The Left Hand of Darkness.sdr/calibre_position.json")
            .is_file()
    );

    let lib2 = Library::create(lib2_dir.path()).await.unwrap();
    let mut store2 = AnchorStore::open(state_dir.path().join("k2.json")).unwrap();
    let imp = import_from_kindle(kindle_dir.path(), &lib2, &mut store2)
        .await
        .unwrap();
    assert_eq!(imp.books_imported, 1);
    assert_eq!(imp.positions_restored, 1);
    assert_eq!(imp.clippings_imported, 1);

    let lib2_uuid = library_uuid(&lib2).await.unwrap();
    let b2 = lib2.list_books().await.unwrap().pop().unwrap();
    let b2_uuid = b2.uuid.clone().unwrap();
    assert_eq!(b2.title, "The Left Hand of Darkness");
    assert_eq!(b2.series.as_deref(), Some("Hainish"));

    let restored_mark = store2.latest_for_book(&lib2_uuid, &b2_uuid).unwrap();
    assert_eq!(restored_mark.offset_ms, 420_500);
    assert_eq!(restored_mark.source_anchor, "ch:2:p:7");
    assert_eq!(restored_mark.recording_sha256, "abc123sha");

    let loaded_clips = load_imported_clippings(&lib2, &b2_uuid).await;
    assert_eq!(loaded_clips, clips);
}

#[tokio::test]
async fn portable_crlib_zip_lossless_roundtrip_and_tamper_detection() {
    let lib1_dir = TempDir::new().unwrap();
    let archive_dir = TempDir::new().unwrap();
    let lib2_dir = TempDir::new().unwrap();
    let state_dir = TempDir::new().unwrap();

    let lib1 = Library::create(lib1_dir.path()).await.unwrap();
    let lib1_uuid = library_uuid(&lib1).await.unwrap();
    lib1.create_custom_column("narrator", "Narrator", "text", false, None)
        .await
        .unwrap();
    lib1.set_virtual_library("favorites", "tags:fav").await.unwrap();

    let b1 = lib1
        .add_book(NewBook {
            title: "Project Hail Mary".into(),
            authors: vec!["Andy Weir".into()],
            tags: vec!["fav".into(), "sci-fi".into()],
            identifiers: BTreeMap::from([("isbn".into(), "9780593135204".into())]),
            ..Default::default()
        })
        .await
        .unwrap();
    let b1_uuid = b1.uuid.clone().unwrap();
    let format_bytes = b"PORTABLE_EBOOK_PAYLOAD";
    let cover_bytes = b"\xFF\xD8\xFF\xE0PORTABLECOVER\xFF\xD9";
    lib1.attach_format_bytes(b1.id, "TXT", format_bytes, true)
        .await
        .unwrap();
    lib1.set_cover_bytes(b1.id, cover_bytes).await.unwrap();
    lib1.set_custom_value(
        b1.id,
        "narrator",
        CustomColumnValue::Text("Ray Porter".into()),
    )
    .await
    .unwrap();

    let mut store1 = AnchorStore::open(state_dir.path().join("p1.json")).unwrap();
    store1
        .record_mark(ReadingMark {
            schema_version: MARK_SCHEMA_VERSION,
            library_uuid: lib1_uuid.clone(),
            book_uuid: b1_uuid.clone(),
            edition: Edition::Study,
            recording_sha256: "portable_sha_999".into(),
            source_anchor: "sec:4:p:12".into(),
            offset_ms: 987_654,
            updated_at_ms: 1_766_601_000_000,
        })
        .unwrap();
    store1.save().unwrap();

    let anns = vec![PortableAnnotation {
        book_uuid: b1_uuid.clone(),
        chapter_index: 3,
        start_offset: 10,
        end_offset: 48,
        color: "yellow".into(),
        kind: "highlight".into(),
        quote: "Amaze! Amaze! Amaze!".into(),
        note: "Best line in the chapter".into(),
        created_at: "2026-12-24T20:00:00Z".into(),
    }];

    let archive_path = archive_dir.path().join("backup.crlib.zip");
    let exp = export_portable_archive(&lib1, &store1, &anns, &archive_path)
        .await
        .unwrap();
    assert_eq!(exp.books_exported, 1);
    assert_eq!(exp.formats_exported, 1);
    assert_eq!(exp.covers_exported, 1);
    assert_eq!(exp.custom_columns_exported, 1);
    assert_eq!(exp.marks_exported, 1);
    assert_eq!(exp.annotations_exported, 1);

    // Import into fresh lib2
    let lib2 = Library::create(lib2_dir.path()).await.unwrap();
    let mut store2 = AnchorStore::open(state_dir.path().join("p2.json")).unwrap();
    let imp = import_portable_archive(&archive_path, &lib2, &mut store2)
        .await
        .unwrap();
    assert_eq!(imp.books_imported, 1);
    assert_eq!(imp.formats_imported, 1);
    assert_eq!(imp.covers_imported, 1);
    assert_eq!(imp.custom_columns_imported, 1);
    assert_eq!(imp.marks_restored, 1);
    assert_eq!(imp.annotations_imported, 1);

    let lib2_uuid = library_uuid(&lib2).await.unwrap();
    let b2 = lib2.list_books().await.unwrap().pop().unwrap();
    let b2_uuid = b2.uuid.clone().unwrap();
    assert_eq!(b2.title, "Project Hail Mary");
    assert_eq!(fs::read(&b2.formats[0].path).unwrap(), format_bytes);
    assert_eq!(lib2.get_cover_bytes(b2.id).await.unwrap().unwrap(), cover_bytes);

    let vals = lib2.get_custom_values("narrator").await.unwrap();
    assert_eq!(
        vals.get(&b2.id),
        Some(&CustomColumnValue::Text("Ray Porter".into()))
    );
    assert_eq!(
        lib2.list_virtual_libraries()
            .await
            .unwrap()
            .get("favorites")
            .map(String::as_str),
        Some("tags:fav")
    );

    let mark2 = store2.latest_for_book(&lib2_uuid, &b2_uuid).unwrap();
    assert_eq!(mark2.offset_ms, 987_654);
    assert_eq!(mark2.edition, Edition::Study);
    assert_eq!(mark2.source_anchor, "sec:4:p:12");

    let restored_anns = load_portable_annotations(&lib2, &b2_uuid).await;
    assert_eq!(restored_anns.len(), 1);
    assert_eq!(restored_anns[0].quote, "Amaze! Amaze! Amaze!");
    assert_eq!(restored_anns[0].note, "Best line in the chapter");

    // Verify tamper detection fails when archive payload is altered.
    let bad_path = archive_dir.path().join("tampered.crlib.zip");
    {
        let orig = fs::read(&archive_path).unwrap();
        let mut bad = orig;
        let last = bad.len() - 1;
        bad[last] ^= 0xFF;
        fs::write(&bad_path, bad).unwrap();
    }
    let lib3_dir = TempDir::new().unwrap();
    let lib3 = Library::create(lib3_dir.path()).await.unwrap();
    let mut store3 = AnchorStore::open(state_dir.path().join("p3.json")).unwrap();
    let err = import_portable_archive(&bad_path, &lib3, &mut store3).await;
    assert!(err.is_err(), "tampered archive must be rejected");
}
