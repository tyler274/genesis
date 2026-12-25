use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use calibre_db::entities::books;
use calibre_db::text::author_to_author_sort;
use calibre_db::{
    CustomColumnValue, Library, MapperAction, MapperRule, NewBook, apply_author_mapper,
    apply_tag_mapper, build_tag_browser_tree, check_library, copy_books_to_library,
    delete_saved_search, eval_calibre_template, export_catalog_bibtex, export_catalog_csv,
    export_catalog_epub, export_catalog_xml, find_similar_books, list_saved_searches, mark_books,
    marked_book_ids, pick_random_book, save_search,
};
use sea_orm::{ActiveModelTrait, EntityTrait, Set};
use tempfile::TempDir;

async fn seed_library(dir: &std::path::Path) -> (Library, i64, i64, i64) {
    let lib = Library::create(dir).await.expect("create lib");
    let src = dir.join("_seed");
    fs::create_dir_all(&src).unwrap();
    let f1 = src.join("alice.epub");
    let f2 = src.join("pride.epub");
    let f3 = src.join("atlas.txt");
    fs::write(&f1, b"PK\x03\x04alice-content-bytes-12345").unwrap();
    fs::write(&f2, b"PK\x03\x04pride-content-bytes").unwrap();
    fs::write(&f3, b"Maps of the world").unwrap();

    let mut ids1 = BTreeMap::new();
    ids1.insert("isbn".into(), "9780000000001".into());
    ids1.insert("uri".into(), "http://www.gutenberg.org/11".into());
    let b1 = lib
        .add_book(NewBook {
            title: "Alice's Adventures in Wonderland".into(),
            authors: vec!["Lewis Carroll".into()],
            tags: vec!["fantasy/classic".into(), "fiction".into(), "News".into()],
            series: Some("Wonderland".into()),
            series_index: Some(1.0),
            publisher: Some("Macmillan".into()),
            comments: Some("Down the rabbit hole.".into()),
            rating: Some(8),
            languages: vec!["eng".into()],
            identifiers: ids1,
            format_files: vec![f1],
        })
        .await
        .unwrap();

    let mut ids2 = BTreeMap::new();
    ids2.insert("isbn".into(), "9798238013428".into());
    let b2 = lib
        .add_book(NewBook {
            title: "Pride and Prejudice".into(),
            authors: vec!["Jane Austen".into()],
            tags: vec!["fiction".into(), "romance".into(), "classic".into()],
            series: Some("Wonderland".into()),
            series_index: Some(2.0),
            publisher: Some("Macmillan".into()),
            comments: None,
            rating: Some(10),
            languages: vec!["eng".into()],
            identifiers: ids2,
            format_files: vec![f2],
        })
        .await
        .unwrap();

    let b3 = lib
        .add_book(NewBook {
            title: "World Atlas".into(),
            authors: vec!["National Geographic Society".into()],
            tags: vec!["reference".into()],
            series: None,
            series_index: None,
            publisher: None,
            comments: None,
            rating: None,
            languages: vec!["eng".into(), "fra".into()],
            identifiers: BTreeMap::new(),
            format_files: vec![f3],
        })
        .await
        .unwrap();

    // Give b1 a cover and distinct pubdates for search differential tests.
    lib.set_cover_bytes(b1.id, b"\xff\xd8\xff\xe0fake-jpeg").await.unwrap();
    for (id, pd) in [
        (b1.id, "2008-06-27 00:00:00+00:00"),
        (b2.id, "1998-06-01 00:00:00+00:00"),
    ] {
        let model = books::Entity::find_by_id(id).one(lib.db()).await.unwrap().unwrap();
        let mut active: books::ActiveModel = model.into();
        active.pubdate = Set(Some(pd.to_string()));
        active.update(lib.db()).await.unwrap();
    }

    // Add a custom column for Tag Browser & Copy-to-Library tests.
    lib.create_custom_column("mood", "Mood", "text", false, None)
        .await
        .unwrap();
    lib.set_custom_value(b1.id, "mood", CustomColumnValue::Text("Whimsical".into()))
        .await
        .unwrap();

    fs::remove_dir_all(&src).ok();
    (lib, b1.id, b2.id, b3.id)
}

#[test]
fn author_sort_preserves_corporate_names() {
    assert_eq!(author_to_author_sort("Lewis Carroll"), "Carroll, Lewis");
    assert_eq!(
        author_to_author_sort("Martin Luther King, Jr."),
        "Martin Luther King, Jr."
    );
    assert_eq!(author_to_author_sort("Ursula K. Le Guin"), "Guin, Ursula K. Le");
    assert_eq!(author_to_author_sort("John Smith III"), "Smith, John III");
    assert_eq!(
        author_to_author_sort("National Geographic Society"),
        "National Geographic Society"
    );
    assert_eq!(author_to_author_sort("MIT Press"), "MIT Press");
    assert_eq!(
        author_to_author_sort("Electronic Frontier Foundation"),
        "Electronic Frontier Foundation"
    );
    assert_eq!(
        author_to_author_sort("Acme Publishing Corp."),
        "Acme Publishing Corp."
    );
}

#[tokio::test]
async fn search_differential_fixes_and_saved_searches() {
    let tmp = TempDir::new().unwrap();
    let (lib, b1, b2, b3) = seed_library(&tmp.path().join("lib")).await;
    let ids = |v: Vec<calibre_db::BookRecord>| v.into_iter().map(|b| b.id).collect::<Vec<_>>();

    // Numeric id comparisons
    assert_eq!(ids(lib.search(&format!("id:>={b2}")).await.unwrap()), vec![b2, b3]);
    assert_eq!(ids(lib.search(&format!("id:<={b2}")).await.unwrap()), vec![b1, b2]);
    assert_eq!(ids(lib.search(&format!("id:>{b1}")).await.unwrap()), vec![b2, b3]);
    assert_eq!(ids(lib.search(&format!("id:<{b2}")).await.unwrap()), vec![b1]);

    // Lowercase boolean `not`
    assert_eq!(
        ids(lib.search("not author:Carroll").await.unwrap()),
        vec![b2, b3]
    );

    // cover:, comments:, series:false/true, pubdate:, identifiers:, size:
    assert_eq!(ids(lib.search("cover:true").await.unwrap()), vec![b1]);
    assert_eq!(ids(lib.search("cover:false").await.unwrap()), vec![b2, b3]);
    assert_eq!(ids(lib.search("comments:true").await.unwrap()), vec![b1]);
    assert_eq!(ids(lib.search("comments:false").await.unwrap()), vec![b2, b3]);
    assert_eq!(ids(lib.search("comments:rabbit").await.unwrap()), vec![b1]);
    assert_eq!(ids(lib.search("series:false").await.unwrap()), vec![b3]);
    assert_eq!(ids(lib.search("series:true").await.unwrap()), vec![b1, b2]);
    assert_eq!(ids(lib.search("pubdate:>2000-01-01").await.unwrap()), vec![b1]);
    assert_eq!(ids(lib.search("pubdate:<=2000-01-01").await.unwrap()), vec![b2]);
    assert_eq!(ids(lib.search("pubdate:true").await.unwrap()), vec![b1, b2]);
    assert_eq!(ids(lib.search("pubdate:false").await.unwrap()), vec![b3]);
    assert_eq!(ids(lib.search("identifiers:true").await.unwrap()), vec![b1, b2]);
    assert_eq!(ids(lib.search("identifiers:false").await.unwrap()), vec![b3]);
    assert_eq!(ids(lib.search("identifiers:uri:").await.unwrap()), vec![b1]);
    assert_eq!(ids(lib.search("identifiers:isbn:9798238").await.unwrap()), vec![b2]);
    assert_eq!(ids(lib.search("size:>25").await.unwrap()), vec![b1]);

    // Saved searches CRUD
    save_search(&lib, "Recent Reads", "pubdate:>2000-01-01").await.unwrap();
    let saved = list_saved_searches(&lib).await.unwrap();
    assert_eq!(
        saved.get("Recent Reads").map(String::as_str),
        Some("pubdate:>2000-01-01")
    );
    assert!(delete_saved_search(&lib, "Recent Reads").await.unwrap());
    assert!(!delete_saved_search(&lib, "Recent Reads").await.unwrap());
}

#[tokio::test]
async fn tag_browser_mappers_similar_mark_random() {
    let tmp = TempDir::new().unwrap();
    let (lib, b1, b2, b3) = seed_library(&tmp.path().join("lib")).await;

    // Tag browser has all 9 built-in categories + 1 custom column (`#mood`).
    let tree = build_tag_browser_tree(&lib).await.unwrap();
    let keys: Vec<&str> = tree.iter().map(|c| c.key.as_str()).collect();
    for required in [
        "authors",
        "languages",
        "series",
        "formats",
        "publisher",
        "rating",
        "tags",
        "identifiers",
        "news",
        "#mood",
    ] {
        assert!(keys.contains(&required), "missing category {required} in {keys:?}");
    }
    let news = tree.iter().find(|c| c.key == "news").unwrap();
    assert_eq!(news.items[0].count, 1);
    let mood = tree.iter().find(|c| c.key == "#mood").unwrap();
    assert!(mood.is_custom);
    assert_eq!(mood.items[0].value, "Whimsical");
    assert_eq!(mood.items[0].count, 1);

    // Similar books (b1 shares series + tag + publisher with b2).
    let similar = find_similar_books(&lib, b1, 5).await.unwrap();
    assert_eq!(similar.len(), 1);
    assert_eq!(similar[0].id, b2);

    // Mark / Pin books
    assert!(marked_book_ids(&lib).await.unwrap().is_empty());
    let m1 = mark_books(&lib, &[b1, b3], true, Some("reading")).await.unwrap();
    assert_eq!(m1, BTreeSet::from([b1, b3]));
    let m2 = mark_books(&lib, &[b3], false, None).await.unwrap();
    assert_eq!(m2, BTreeSet::from([b1]));

    // Pick random book deterministically
    let r1 = pick_random_book(&lib, Some(12345), None).await.unwrap().unwrap();
    let r2 = pick_random_book(&lib, Some(12345), None).await.unwrap().unwrap();
    assert_eq!(r1.id, r2.id);
    let r_filtered = pick_random_book(&lib, Some(7), Some("series:Wonderland"))
        .await
        .unwrap()
        .unwrap();
    assert!(r_filtered.id == b1 || r_filtered.id == b2);

    // Tag mapper: split `fantasy/classic`, rename `News` -> `Periodicals`, remove `reference`, capitalize.
    let changed = apply_tag_mapper(
        &lib,
        &[
            MapperRule {
                match_pattern: "/".into(),
                is_regex: true,
                action: MapperAction::Split,
                replacement: String::new(),
                delimiter: Some("/".into()),
                case_sensitive: false,
            },
            MapperRule {
                match_pattern: "news".into(),
                is_regex: false,
                action: MapperAction::Rename,
                replacement: "Periodicals".into(),
                delimiter: None,
                case_sensitive: false,
            },
            MapperRule {
                match_pattern: "reference".into(),
                is_regex: false,
                action: MapperAction::Remove,
                replacement: String::new(),
                delimiter: None,
                case_sensitive: false,
            },
            MapperRule {
                match_pattern: String::new(),
                is_regex: false,
                action: MapperAction::Capitalize,
                replacement: String::new(),
                delimiter: None,
                case_sensitive: false,
            },
        ],
    )
    .await
    .unwrap();
    assert_eq!(changed, 3);
    let b1_after = lib.get_book(b1).await.unwrap();
    assert!(b1_after.tags.contains(&"Fantasy".to_string()));
    assert!(b1_after.tags.contains(&"Classic".to_string()));
    assert!(b1_after.tags.contains(&"Periodicals".to_string()));
    assert!(lib.get_book(b3).await.unwrap().tags.is_empty());

    // Author mapper: regex replace
    let a_changed = apply_author_mapper(
        &lib,
        &[MapperRule {
            match_pattern: "^Lewis (.+)$".into(),
            is_regex: true,
            action: MapperAction::RegexReplace,
            replacement: "L. $1".into(),
            delimiter: None,
            case_sensitive: false,
        }],
    )
    .await
    .unwrap();
    assert_eq!(a_changed, 1);
    assert_eq!(lib.get_book(b1).await.unwrap().authors, vec!["L. Carroll"]);
}

#[tokio::test]
async fn check_library_copy_to_library_catalogs_and_templates() {
    let tmp = TempDir::new().unwrap();
    let (src, b1, _b2, _b3) = seed_library(&tmp.path().join("src_lib")).await;

    // Clean check passes
    let clean = check_library(&src).await.unwrap();
    assert!(clean.ok, "expected clean report: {clean:?}");

    // Inject an extra file and orphan folder -> detected by check_library
    let b1_rec = src.get_book(b1).await.unwrap();
    let extra = src.root().join(&b1_rec.path).join("stray.tmp");
    fs::write(&extra, b"oops").unwrap();
    let orphan = src.root().join("Ghost Author").join("Lost Book (999)");
    fs::create_dir_all(&orphan).unwrap();

    let dirty = check_library(&src).await.unwrap();
    assert!(!dirty.ok);
    assert_eq!(dirty.extra_unindexed_files.len(), 1);
    assert_eq!(dirty.orphan_folders.len(), 1);

    // Clean up extra file so copy test sees clean book
    fs::remove_file(&extra).unwrap();
    fs::remove_dir_all(src.root().join("Ghost Author")).unwrap();

    // Copy-to-Library (with metadata, format, cover, custom column!)
    let dst = Library::create(&tmp.path().join("dst_lib")).await.unwrap();
    let copied = copy_books_to_library(&src, &dst, &[b1], false).await.unwrap();
    assert_eq!(copied.len(), 1);
    let c = &copied[0];
    assert_eq!(c.title, "Alice's Adventures in Wonderland");
    assert_eq!(c.formats.len(), 1);
    assert!(dst.get_cover_bytes(c.id).await.unwrap().is_some());
    let dst_mood = dst.get_custom_values("mood").await.unwrap();
    assert_eq!(
        dst_mood.get(&c.id),
        Some(&CustomColumnValue::Text("Whimsical".into()))
    );
    assert_eq!(src.list_books().await.unwrap().len(), 3);

    // Catalog exporters: CSV, BibTeX, XML, EPUB
    let csv = export_catalog_csv(&src).await.unwrap();
    assert!(csv.starts_with("id,title,authors"));
    assert!(csv.contains("Alice's Adventures in Wonderland"));

    let bib = export_catalog_bibtex(&src).await.unwrap();
    assert!(bib.contains("@book{book_"));
    assert!(bib.contains("Lewis Carroll"));

    let xml = export_catalog_xml(&src).await.unwrap();
    assert!(xml.contains("<calibredb>"));
    assert!(xml.contains("<title>Pride and Prejudice</title>"));

    let epub = export_catalog_epub(&src, "My Library Catalog").await.unwrap();
    assert!(epub.starts_with(b"PK\x03\x04"));
    let epub_str = String::from_utf8_lossy(&epub);
    assert!(epub_str.contains("application/epub+zip"));
    assert!(epub_str.contains("My Library Catalog"));
    assert!(epub_str.contains("Alice&apos;s Adventures in Wonderland"));

    // Template evaluator (upstream SafeFormat probes!)
    assert_eq!(
        eval_calibre_template("{title:uppercase()}", &b1_rec),
        "ALICE'S ADVENTURES IN WONDERLAND"
    );
    assert_eq!(
        eval_calibre_template("{title:lowercase()}", &b1_rec),
        "alice's adventures in wonderland"
    );
    assert_eq!(
        eval_calibre_template("{title:shorten(5,-,5)}", &b1_rec),
        "Alice-rland"
    );
    assert_eq!(
        eval_calibre_template(
            r#"program: strcat(field("authors"), " :: ", field("title"))"#,
            &b1_rec
        ),
        "Lewis Carroll :: Alice's Adventures in Wonderland"
    );
    assert_eq!(
        eval_calibre_template("{authors|By |!}", &b1_rec),
        "By Lewis Carroll!"
    );
    assert_eq!(
        eval_calibre_template("{series:ifempty(Standalone)}", &b1_rec),
        "Wonderland"
    );
    assert_eq!(
        eval_calibre_template("{rating:rating_to_stars(1)}", &b1_rec),
        "★★★★"
    );
    assert_eq!(
        eval_calibre_template(r"{title:re(\s+,_)}", &b1_rec),
        "Alice's_Adventures_in_Wonderland"
    );
    assert_eq!(
        eval_calibre_template("{pubdate:format_date(yyyy-MM)}", &b1_rec),
        "2008-06"
    );
    assert_eq!(
        eval_calibre_template("{series}/{series_index:0>2s} - {title}", &b1_rec),
        "Wonderland/01 - Alice's Adventures in Wonderland"
    );
}
