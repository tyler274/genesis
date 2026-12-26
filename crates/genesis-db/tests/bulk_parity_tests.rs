#![deny(warnings)]

use std::collections::BTreeMap;

use genesis_db::{
    BulkMetadataPatch, BulkTextField, DuplicateKind, Library, MetadataUpdate, NewBook,
    bulk_edit_metadata, bulk_regex_replace, find_duplicates, format_save_template, library_uuid,
};
use tempfile::TempDir;

#[tokio::test]
async fn bulk_edit_and_regex_replace_roundtrip() {
    let dir = TempDir::new().unwrap();
    let lib = Library::create(dir.path()).await.unwrap();

    let lid = library_uuid(&lib).await.unwrap();
    assert!(!lid.is_empty());

    let b1 = lib
        .add_book(NewBook {
            title: "Book One - Old Edition".into(),
            authors: vec!["Alice Smith".into()],
            tags: vec!["sci-fi".into(), "draft".into()],
            identifiers: BTreeMap::from([("isbn".into(), "978-0-123456-78-9".into())]),
            ..Default::default()
        })
        .await
        .unwrap();
    let b2 = lib
        .add_book(NewBook {
            title: "Book Two - Old Edition".into(),
            authors: vec!["Bob Jones".into()],
            tags: vec!["fantasy".into()],
            ..Default::default()
        })
        .await
        .unwrap();

    let mut add_ids = BTreeMap::new();
    add_ids.insert("goodreads".into(), "12345".into());
    let patch = BulkMetadataPatch {
        add_tags: vec!["reviewed".into(), "SCI-FI".into()],
        remove_tags: vec!["draft".into()],
        publisher: Some(Some("Orbital Press".into())),
        rating: Some(Some(8)),
        add_identifiers: add_ids,
        ..Default::default()
    };
    let updated = bulk_edit_metadata(&lib, &[b1.id, b2.id], &patch)
        .await
        .unwrap();
    assert_eq!(updated.len(), 2);
    assert!(updated[0].tags.iter().any(|t| t == "reviewed"));
    assert!(!updated[0].tags.iter().any(|t| t == "draft"));
    // Case-insensitive dedupe: SCI-FI should not duplicate existing sci-fi.
    assert_eq!(
        updated[0]
            .tags
            .iter()
            .filter(|t| t.eq_ignore_ascii_case("sci-fi"))
            .count(),
        1
    );
    assert_eq!(updated[0].publisher.as_deref(), Some("Orbital Press"));
    assert_eq!(updated[1].rating, Some(8));
    assert_eq!(
        updated[0].identifiers.get("goodreads").map(String::as_str),
        Some("12345")
    );

    let changes = bulk_regex_replace(
        &lib,
        &[b1.id, b2.id],
        BulkTextField::Title,
        r" - Old Edition$",
        " (2nd Ed)",
    )
    .await
    .unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].after, "Book One (2nd Ed)");
    assert_eq!(changes[1].after, "Book Two (2nd Ed)");

    let b1_after = lib.get_book(b1.id).await.unwrap();
    assert_eq!(b1_after.title, "Book One (2nd Ed)");

    // Regex replace on tags and comments
    lib.set_metadata(
        b1.id,
        MetadataUpdate {
            comments: Some(Some("Legacy publisher note".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let comment_changes = bulk_regex_replace(
        &lib,
        &[b1.id, b2.id],
        BulkTextField::Comments,
        r"Legacy",
        "Updated",
    )
    .await
    .unwrap();
    assert_eq!(comment_changes.len(), 1);
    assert_eq!(
        lib.get_book(b1.id).await.unwrap().comments.as_deref(),
        Some("Updated publisher note")
    );
}

#[tokio::test]
async fn find_duplicates_detects_isbn_title_author_and_sha256() {
    let dir = TempDir::new().unwrap();
    let lib = Library::create(dir.path()).await.unwrap();

    let payload = b"identical ebook content for sha256 dedupe test";
    let b1 = lib
        .add_book(NewBook {
            title: "The Starlight Engine".into(),
            authors: vec!["Clara Vance".into()],
            identifiers: BTreeMap::from([("isbn".into(), "978-1-4028-9462-6".into())]),
            ..Default::default()
        })
        .await
        .unwrap();
    lib.attach_format_bytes(b1.id, "TXT", payload, true)
        .await
        .unwrap();

    let b2 = lib
        .add_book(NewBook {
            title: "the starlight engine!".into(),
            authors: vec!["Clara Vance".into()],
            identifiers: BTreeMap::from([("isbn".into(), "9781402894626".into())]),
            ..Default::default()
        })
        .await
        .unwrap();
    lib.attach_format_bytes(b2.id, "TXT", payload, true)
        .await
        .unwrap();

    let b3 = lib
        .add_book(NewBook {
            title: "Unrelated Volume".into(),
            authors: vec!["Dan Miller".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    lib.attach_format_bytes(b3.id, "TXT", b"different content", true)
        .await
        .unwrap();

    let groups = find_duplicates(&lib).await.unwrap();
    assert!(groups.iter().any(|g| g.kind == DuplicateKind::Isbn && g.book_ids == vec![b1.id, b2.id]));
    assert!(
        groups
            .iter()
            .any(|g| g.kind == DuplicateKind::TitleAuthor && g.book_ids == vec![b1.id, b2.id])
    );
    assert!(
        groups
            .iter()
            .any(|g| g.kind == DuplicateKind::FormatSha256 && g.book_ids == vec![b1.id, b2.id])
    );
}

#[tokio::test]
async fn format_save_template_renders_and_sanitizes() {
    let dir = TempDir::new().unwrap();
    let lib = Library::create(dir.path()).await.unwrap();
    let book = lib
        .add_book(NewBook {
            title: "A Voyage: To Mars?/Now".into(),
            authors: vec!["Jane Doe".into(), "John Roe".into()],
            series: Some("Solar Saga".into()),
            series_index: Some(3.0),
            tags: vec!["sci-fi".into(), "space".into()],
            ..Default::default()
        })
        .await
        .unwrap();

    let rendered = format_save_template(
        "{author}/{series}/{series_index:02d} - {title} [{id:03d}]",
        &book,
    );
    assert_eq!(rendered, "Jane Doe/Solar Saga/03 - A Voyage_ To Mars__Now [001]");

    let rendered_multi = format_save_template("{author_sort}/{authors} ({tags})", &book);
    assert!(rendered_multi.contains("Doe, Jane & Roe, John"));
    assert!(rendered_multi.contains("Jane Doe & John Roe"));
    assert!(rendered_multi.contains("sci-fi, space"));

    let traversal = format_save_template("../{author}/../../{title}", &book);
    assert!(!traversal.contains(".."));
    assert_eq!(traversal, "Jane Doe/A Voyage_ To Mars__Now");
}
