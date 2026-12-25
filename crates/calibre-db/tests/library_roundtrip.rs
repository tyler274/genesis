use std::collections::BTreeMap;
use std::fs;
use std::process::Command;

use calibre_db::entities::{books, metadata_dirtied};
use calibre_db::{
    CustomColumnValue, Error, Library, MetadataUpdate, NewBook, SearchExpr, compile_search,
    parse_search,
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use tempfile::TempDir;

#[tokio::test]
async fn roundtrip_crud_search_formats_opf_and_integrity() {
    let tmp = TempDir::new().expect("tempdir");
    let lib_dir = tmp.path().join("library");
    let src_dir = tmp.path().join("src");
    fs::create_dir_all(&src_dir).expect("mkdir src");

    let epub_v1 = src_dir.join("dune.epub");
    let epub_v2 = src_dir.join("dune_v2.epub");
    let txt_file = src_dir.join("notes.txt");
    fs::write(&epub_v1, b"PK\x03\x04fake-epub-v1-bytes").expect("write epub v1");
    fs::write(&epub_v2, b"PK\x03\x04fake-epub-v2-bytes-longer").expect("write epub v2");
    fs::write(&txt_file, b"Chapter 1\nIt is a dark and stormy night.\n").expect("write txt");

    let lib = Library::create(&lib_dir).await.expect("create library");

    // Add book 1
    let mut ids1 = BTreeMap::new();
    ids1.insert("isbn".to_string(), "9780441172719".to_string());
    let b1 = lib
        .add_book(NewBook {
            title: "The Dune Chronicles".into(),
            authors: vec!["Frank Herbert".into()],
            tags: vec!["Sci-Fi".into(), "Classic".into()],
            series: Some("Dune".into()),
            series_index: Some(1.0),
            publisher: Some("Chilton Books".into()),
            comments: Some("Desert planet Arrakis & spice melange.".into()),
            rating: Some(10),
            languages: vec!["eng".into()],
            identifiers: ids1,
            format_files: vec![epub_v1.clone()],
        })
        .await
        .expect("add book 1");

    assert_eq!(b1.title, "The Dune Chronicles");
    assert_eq!(b1.sort.as_deref(), Some("Dune Chronicles, The"));
    assert_eq!(b1.authors, vec!["Frank Herbert"]);
    assert_eq!(b1.author_sort.as_deref(), Some("Herbert, Frank"));
    assert_eq!(b1.series.as_deref(), Some("Dune"));
    assert_eq!(b1.publisher.as_deref(), Some("Chilton Books"));
    assert_eq!(b1.identifiers.get("isbn").map(String::as_str), Some("9780441172719"));
    assert_eq!(b1.formats.len(), 1);
    assert_eq!(b1.formats[0].format, "EPUB");
    assert!(b1.uuid.is_some());

    // Add book 2
    let b2 = lib
        .add_book(NewBook {
            title: "The Left Hand of Darkness".into(),
            authors: vec!["Ursula K. Le Guin".into()],
            tags: vec!["Sci-Fi".into(), "Award".into()],
            series: Some("Hainish Cycle".into()),
            series_index: Some(4.0),
            publisher: Some("Ace Books".into()),
            comments: Some("Winter planet Gethen.".into()),
            format_files: vec![txt_file.clone()],
            ..Default::default()
        })
        .await
        .expect("add book 2");

    // Reopen from disk via Library::open
    let lib = Library::open(&lib_dir).await.expect("reopen library");
    let all = lib.list_books().await.expect("list books");
    assert_eq!(all.len(), 2);

    // Search coverage
    let ids = |res: Vec<calibre_db::BookRecord>| res.into_iter().map(|b| b.id).collect::<Vec<_>>();
    assert_eq!(ids(lib.search("author:herbert").await.unwrap()), vec![b1.id]);
    assert_eq!(
        ids(lib.search("author:\"Ursula K. Le Guin\"").await.unwrap()),
        vec![b2.id]
    );
    assert_eq!(ids(lib.search("tag:sci-fi").await.unwrap()), vec![b1.id, b2.id]);
    assert_eq!(ids(lib.search("tag:=Classic").await.unwrap()), vec![b1.id]);
    assert_eq!(ids(lib.search("series:hainish").await.unwrap()), vec![b2.id]);
    assert_eq!(ids(lib.search("formats:EPUB").await.unwrap()), vec![b1.id]);
    assert_eq!(ids(lib.search("formats:txt").await.unwrap()), vec![b2.id]);
    assert_eq!(
        ids(lib.search("title:\"Left Hand\"").await.unwrap()),
        vec![b2.id]
    );
    assert_eq!(
        ids(lib.search("tag:sci-fi AND NOT author:herbert").await.unwrap()),
        vec![b2.id]
    );
    assert_eq!(
        ids(lib.search("series:Dune OR formats:TXT").await.unwrap()),
        vec![b1.id, b2.id]
    );
    assert_eq!(ids(lib.search("Gethen").await.unwrap()), vec![b2.id]);
    assert_eq!(
        ids(lib.search("(tag:classic OR tag:award) AND formats:epub").await.unwrap()),
        vec![b1.id]
    );

    // attach_format must refuse to clobber unless replace=true
    let err = lib
        .attach_format(b1.id, &epub_v2, Some("EPUB"), false)
        .await
        .expect_err("must not clobber existing format");
    assert!(matches!(err, Error::FormatAlreadyExists { .. }));

    // Original bytes intact
    let export_v1 = src_dir.join("out_v1.epub");
    lib.export_format(b1.id, "epub", &export_v1)
        .await
        .expect("export v1");
    assert_eq!(fs::read(&export_v1).unwrap(), fs::read(&epub_v1).unwrap());

    // Replace=true succeeds atomically
    let replaced = lib
        .attach_format(b1.id, &epub_v2, Some("EPUB"), true)
        .await
        .expect("replace epub");
    assert_eq!(replaced.uncompressed_size as usize, fs::read(&epub_v2).unwrap().len());
    let export_v2 = src_dir.join("out_v2.epub");
    lib.export_format(b1.id, "EPUB", &export_v2)
        .await
        .expect("export v2");
    assert_eq!(fs::read(&export_v2).unwrap(), fs::read(&epub_v2).unwrap());

    // set_metadata updates DB and marks metadata_dirtied
    let updated = lib
        .set_metadata(
            b1.id,
            MetadataUpdate {
                title: Some("Dune".into()),
                tags: Some(vec!["Sci-Fi".into(), "Masterpiece".into()]),
                comments: Some(Some("He who controls the spice controls the universe.".into())),
                ..Default::default()
            },
        )
        .await
        .expect("set_metadata");
    assert_eq!(updated.title, "Dune");
    assert_eq!(updated.sort.as_deref(), Some("Dune"));
    assert_eq!(updated.tags, vec!["Sci-Fi", "Masterpiece"]);

    let dirtied = metadata_dirtied::Entity::find()
        .filter(metadata_dirtied::Column::Book.eq(b1.id))
        .one(lib.db())
        .await
        .unwrap();
    assert!(dirtied.is_some());

    // write_metadata_opf persists XML and clears metadata_dirtied
    let opf_path = lib.write_metadata_opf(b1.id).await.expect("write opf");
    let opf_xml = fs::read_to_string(&opf_path).expect("read opf");
    assert!(opf_xml.contains("<dc:title>Dune</dc:title>"));
    assert!(opf_xml.contains("Frank Herbert"));
    assert!(opf_xml.contains("<dc:subject>Masterpiece</dc:subject>"));
    assert!(opf_xml.contains("calibre:series"));
    assert!(opf_xml.contains("9780441172719"));

    let dirtied_after = metadata_dirtied::Entity::find()
        .filter(metadata_dirtied::Column::Book.eq(b1.id))
        .one(lib.db())
        .await
        .unwrap();
    assert!(dirtied_after.is_none());

    // Preferences round-trip (Calibre stores preference values as JSON strings)
    lib.set_preference("voicebox_test_key", "\"enabled\"")
        .await
        .unwrap();
    assert_eq!(
        lib.get_preference("voicebox_test_key").await.unwrap().as_deref(),
        Some("\"enabled\"")
    );
    lib.set_preference("voicebox_test_key", "\"updated\"")
        .await
        .unwrap();
    assert_eq!(
        lib.get_preference("voicebox_test_key").await.unwrap().as_deref(),
        Some("\"updated\"")
    );

    // Integrity check passes
    let report = lib.check_integrity().await.expect("check_integrity");
    assert!(report.ok, "expected integrity ok, got {report:?}");
    assert_eq!(report.pragma_integrity, "ok");
    assert!(report.missing_metadata_opf.is_empty());

    // Verify FTS helper handles missing full-text-search.db gracefully
    assert!(lib.search_fts("spice", false, 10).await.unwrap().is_empty());

    // Typed SeaORM entity query works directly
    let found_via_entity = books::Entity::find_by_id(b1.id)
        .one(lib.db())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found_via_entity.title, "Dune");

    // Verify Python Calibre `calibredb check_library` if available on PATH
    if let Ok(status) = Command::new("calibredb").arg("--version").output()
        && status.status.success() {
            let check = Command::new("calibredb")
                .args(["check_library", "--library-path"])
                .arg(&lib_dir)
                .env("CALIBRE_CONFIG_DIRECTORY", tmp.path().join("calibre-cfg"))
                .env("QT_QPA_PLATFORM", "offscreen")
                .output()
                .expect("run calibredb check_library");
            let stdout = String::from_utf8_lossy(&check.stdout);
            let stderr = String::from_utf8_lossy(&check.stderr);
            if !check.status.success() && stderr.contains("Another calibre program") {
                // Host Calibre holds the global single-instance lock; validate the
                // disposable library directly with Python Calibre's LibraryDatabase + CheckLibrary.
                let py_script = r#"
import json, sys
from calibre.db.legacy import LibraryDatabase
from calibre.library.check_library import CHECKS, CheckLibrary

lib_dir = sys.argv[1]
db = LibraryDatabase(lib_dir)
checker = CheckLibrary(lib_dir, db)
checker.scan_library([], [])
issues = {name: getattr(checker, name, []) for name, *_ in CHECKS if getattr(checker, name, [])}
print(json.dumps({"books": len(db.new_api.all_book_ids()), "issues": issues}))
db.close()
if issues:
    sys.exit(2)
"#;
                let dbg = Command::new("calibre-debug")
                    .args(["-c", py_script, "--"])
                    .arg(&lib_dir)
                    .env("CALIBRE_CONFIG_DIRECTORY", tmp.path().join("calibre-cfg"))
                    .env("QT_QPA_PLATFORM", "offscreen")
                    .output()
                    .expect("run calibre-debug CheckLibrary");
                let d_out = String::from_utf8_lossy(&dbg.stdout);
                let d_err = String::from_utf8_lossy(&dbg.stderr);
                assert!(
                    dbg.status.success(),
                    "calibre-debug CheckLibrary failed (status={}):\nstdout: {d_out}\nstderr: {d_err}",
                    dbg.status
                );
                eprintln!("calibre-debug CheckLibrary passed: {}", d_out.trim());
            } else {
                assert!(
                    check.status.success(),
                    "calibredb check_library failed (status={}):\nstdout: {stdout}\nstderr: {stderr}",
                    check.status
                );
                assert!(
                    !stdout.contains("Missing book formats")
                        && !stdout.contains("Extra book formats"),
                    "calibredb check_library reported format anomalies:\nstdout: {stdout}\nstderr: {stderr}"
                );
            }
        }

    // Remove book 2 (with files) and verify cleanup
    let b2_dir = lib_dir.join(&b2.path);
    assert!(b2_dir.is_dir());
    lib.remove_book(b2.id, true).await.expect("remove book 2");
    assert!(!b2_dir.exists());
    assert_eq!(lib.list_books().await.unwrap().len(), 1);
    let report_after = lib.check_integrity().await.unwrap();
    assert!(report_after.ok, "integrity after remove failed: {report_after:?}");
}

#[test]
fn search_parser_ast_and_errors() {
    assert!(parse_search("   ").unwrap().is_none());
    assert!(compile_search("").unwrap().is_none());

    let ast = parse_search("author:\"Frank Herbert\" (tag:sci-fi OR NOT formats:pdf)")
        .unwrap()
        .unwrap();
    assert!(matches!(ast, SearchExpr::And(_, _)));

    assert!(parse_search("title:\"unterminated").is_err());
    assert!(parse_search("(tag:sci-fi").is_err());
    assert!(compile_search("id:notanumber").is_err());
}

#[tokio::test]
async fn fts5_annotations_query_via_sea_query() {
    let tmp = TempDir::new().expect("tempdir");
    let lib_dir = tmp.path().join("lib");
    let lib = Library::create(&lib_dir).await.expect("create");
    let book = lib
        .add_book(NewBook::new("Fts Book"))
        .await
        .expect("add book");

    // Seed an annotation row; Calibre's trigger populates `annotations_fts`.
    use sea_orm::{ConnectionTrait, DbBackend, Statement};
    lib.db()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO annotations (book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            [
                book.id.into(),
                "EPUB".into(),
                "local".into(),
                "viewer".into(),
                1.0_f64.into(),
                "a1".into(),
                "highlight".into(),
                "{}".into(),
                "The fearless sandworm crossed the endless dune sea".into(),
            ],
        ))
        .await
        .expect("insert annotation");

    let hits = lib
        .search_annotations_fts("sandworm", 10)
        .await
        .expect("fts search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].book, book.id);
    assert_eq!(hits[0].format, "EPUB");
    assert!(
        hits[0]
            .snippet
            .as_deref()
            .unwrap_or("")
            .contains("[sandworm]"),
        "unexpected snippet: {:?}",
        hits[0].snippet
    );
}

#[tokio::test]
async fn calibre_parity_custom_columns_ratings_languages_vl_covers_and_merges() {
    let tmp = TempDir::new().expect("tempdir");
    let lib_dir = tmp.path().join("parity_lib");
    let lib = Library::create(&lib_dir).await.expect("create library");

    let b1 = lib
        .add_book(NewBook {
            title: "Book Two".into(),
            authors: vec!["A. Writer".into()],
            tags: vec!["scifi".into(), "space".into()],
            series: Some("Saga".into()),
            series_index: Some(2.0),
            rating: Some(8),
            languages: vec!["eng".into(), "fra".into()],
            ..Default::default()
        })
        .await
        .expect("add b1");

    let b2 = lib
        .add_book(NewBook {
            title: "Book One".into(),
            authors: vec!["A Writer".into()],
            tags: vec!["sci-fi".into(), "classic".into()],
            series: Some("Saga".into()),
            series_index: Some(1.0),
            rating: Some(10),
            languages: vec!["eng".into()],
            ..Default::default()
        })
        .await
        .expect("add b2");

    let b3 = lib
        .add_book(NewBook {
            title: "Unrated Book".into(),
            authors: vec!["Someone Else".into()],
            tags: vec!["history".into()],
            languages: vec!["deu".into()],
            ..Default::default()
        })
        .await
        .expect("add b3");

    // Rating & language hydration + search
    assert_eq!(b1.rating, Some(8));
    assert_eq!(b1.languages, vec!["eng", "fra"]);
    assert_eq!(b3.rating, None);

    let ids = |res: Vec<calibre_db::BookRecord>| res.into_iter().map(|b| b.id).collect::<Vec<_>>();
    assert_eq!(ids(lib.search("rating:>=8").await.unwrap()), vec![b1.id, b2.id]);
    assert_eq!(ids(lib.search("rating:=10").await.unwrap()), vec![b2.id]);
    assert_eq!(ids(lib.search("rating:true").await.unwrap()), vec![b1.id, b2.id]);
    assert_eq!(ids(lib.search("rating:false").await.unwrap()), vec![b3.id]);
    assert_eq!(ids(lib.search("languages:fra").await.unwrap()), vec![b1.id]);
    assert_eq!(ids(lib.search("languages:eng").await.unwrap()), vec![b1.id, b2.id]);

    // Series sort
    let sorted = lib.sort_by_series_index("saga").await.unwrap();
    assert_eq!(ids(sorted), vec![b2.id, b1.id]);

    // Update rating & languages + verify OPF
    let updated = lib
        .set_metadata(
            b3.id,
            MetadataUpdate {
                rating: Some(Some(6)),
                languages: Some(vec!["spa".into()]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.rating, Some(6));
    assert_eq!(updated.languages, vec!["spa"]);
    let opf = fs::read_to_string(lib.write_metadata_opf(b3.id).await.unwrap()).unwrap();
    assert!(opf.contains("<dc:language>spa</dc:language>"));
    assert!(opf.contains("calibre:rating\" content=\"6\""));

    // Custom columns (text, multi-text, int, float, bool, series, rating, datetime, comments)
    let read_col = lib
        .create_custom_column("read", "Read", "bool", false, None)
        .await
        .unwrap();
    assert_eq!(read_col.label, "read");
    lib.create_custom_column("shelves", "Shelves", "text", true, None)
        .await
        .unwrap();
    lib.create_custom_column("subseries", "Subseries", "series", false, None)
        .await
        .unwrap();
    lib.create_custom_column("score", "Score", "float", false, None)
        .await
        .unwrap();
    lib.create_custom_column("pages", "Pages", "int", false, None)
        .await
        .unwrap();
    lib.create_custom_column("my_rating", "My Rating", "rating", false, None)
        .await
        .unwrap();

    let cols = lib.list_custom_columns().await.unwrap();
    assert_eq!(cols.len(), 6);

    lib.set_custom_value(b1.id, "#read", CustomColumnValue::Bool(true))
        .await
        .unwrap();
    lib.set_custom_value(
        b1.id,
        "shelves",
        CustomColumnValue::Multiple(vec!["Favorites".into(), "Audiobooks".into()]),
    )
    .await
    .unwrap();
    lib.set_custom_value(
        b2.id,
        "subseries",
        CustomColumnValue::Series {
            name: "Arc Alpha".into(),
            index: 1.5,
        },
    )
    .await
    .unwrap();
    lib.set_custom_value(b2.id, "score", CustomColumnValue::Float(4.75))
        .await
        .unwrap();
    lib.set_custom_value(b2.id, "pages", CustomColumnValue::Int(420))
        .await
        .unwrap();
    lib.set_custom_value(b2.id, "my_rating", CustomColumnValue::Rating(9))
        .await
        .unwrap();

    assert_eq!(
        lib.get_custom_values("read").await.unwrap().get(&b1.id),
        Some(&CustomColumnValue::Bool(true))
    );
    assert_eq!(
        lib.get_custom_values("shelves").await.unwrap().get(&b1.id),
        Some(&CustomColumnValue::Multiple(vec![
            "Favorites".into(),
            "Audiobooks".into()
        ]))
    );
    assert_eq!(
        lib.get_custom_values("subseries").await.unwrap().get(&b2.id),
        Some(&CustomColumnValue::Series {
            name: "Arc Alpha".into(),
            index: 1.5
        })
    );
    assert_eq!(
        lib.get_custom_values("score").await.unwrap().get(&b2.id),
        Some(&CustomColumnValue::Float(4.75))
    );
    assert_eq!(
        lib.get_custom_values("pages").await.unwrap().get(&b2.id),
        Some(&CustomColumnValue::Int(420))
    );
    assert_eq!(
        lib.get_custom_values("my_rating").await.unwrap().get(&b2.id),
        Some(&CustomColumnValue::Rating(9))
    );

    // Clear custom value
    lib.set_custom_value(b1.id, "read", CustomColumnValue::Null)
        .await
        .unwrap();
    assert!(!lib.get_custom_values("read").await.unwrap().contains_key(&b1.id));

    // Saved searches & virtual libraries
    lib.set_saved_search("Top Rated", "rating:>=8").await.unwrap();
    assert_eq!(
        lib.list_saved_searches().await.unwrap().get("Top Rated").map(String::as_str),
        Some("rating:>=8")
    );
    assert!(lib.delete_saved_search("Top Rated").await.unwrap());
    assert!(lib.list_saved_searches().await.unwrap().is_empty());

    lib.set_virtual_library("English", "languages:eng").await.unwrap();
    assert_eq!(
        ids(lib.search_in_virtual_library("English", "rating:=10").await.unwrap()),
        vec![b2.id]
    );
    assert_eq!(
        ids(lib.search_in_virtual_library("English", "").await.unwrap()),
        vec![b1.id, b2.id]
    );
    assert!(lib.delete_virtual_library("English").await.unwrap());

    // Cover image atomic write + read
    assert_eq!(lib.get_cover_bytes(b1.id).await.unwrap(), None);
    let fake_jpg = b"\xff\xd8\xff\xe0FAKECOVER\xff\xd9";
    let cover_path = lib.set_cover_bytes(b1.id, fake_jpg).await.unwrap();
    assert!(cover_path.ends_with("cover.jpg"));
    assert_eq!(
        lib.get_cover_bytes(b1.id).await.unwrap().as_deref(),
        Some(&fake_jpg[..])
    );
    assert!(lib.get_book(b1.id).await.unwrap().has_cover);

    // Rename & merge tags
    assert!(lib.rename_tag("space", "outer-space").await.unwrap());
    assert!(lib.get_book(b1.id).await.unwrap().tags.contains(&"outer-space".to_string()));
    let merged_tags = lib.merge_tags(&["scifi", "sci-fi"], "Science Fiction").await.unwrap();
    assert_eq!(merged_tags, 2);
    assert!(
        lib.get_book(b1.id)
            .await
            .unwrap()
            .tags
            .contains(&"Science Fiction".to_string())
    );
    assert!(
        lib.get_book(b2.id)
            .await
            .unwrap()
            .tags
            .contains(&"Science Fiction".to_string())
    );

    // Rename & merge authors
    assert!(lib.rename_author("A. Writer", "Alice Writer").await.unwrap());
    assert_eq!(lib.get_book(b1.id).await.unwrap().authors, vec!["Alice Writer"]);
    assert_eq!(
        lib.get_book(b1.id).await.unwrap().author_sort.as_deref(),
        Some("Writer, Alice")
    );
    let merged_authors = lib.merge_authors(&["A Writer"], "Alice Writer").await.unwrap();
    assert_eq!(merged_authors, 1);
    assert_eq!(lib.get_book(b2.id).await.unwrap().authors, vec!["Alice Writer"]);

    // Integrity check stays green
    let report = lib.check_integrity().await.unwrap();
    assert!(report.ok, "integrity failed: {report:?}");
}
