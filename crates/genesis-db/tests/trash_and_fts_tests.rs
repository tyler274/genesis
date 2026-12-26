#![deny(warnings)]

use genesis_db::{
    CustomColumnValue, Library, NewBook, index_book_fts_text, list_trash, move_book_to_trash,
    restore_book_from_trash,
};
use tempfile::TempDir;

#[tokio::test]
async fn trash_and_restore_preserves_metadata_files_cover_and_custom_columns() {
    let tmp = TempDir::new().unwrap();
    let lib = Library::create(tmp.path().join("lib")).await.unwrap();
    lib.create_custom_column("notes", "Notes", "text", false, None)
        .await
        .unwrap();

    let book = lib
        .add_book(NewBook {
            title: "Dune".into(),
            authors: vec!["Frank Herbert".into()],
            tags: vec!["Sci-Fi".into(), "Classic".into()],
            series: Some("Dune Chronicles".into()),
            series_index: Some(1.0),
            publisher: Some("Chilton".into()),
            comments: Some("Arrakis awaits.".into()),
            rating: Some(10),
            languages: vec!["eng".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    lib.attach_format_bytes(book.id, "TXT", b"Fear is the mind-killer.", true)
        .await
        .unwrap();
    lib.set_cover_bytes(book.id, &[0xFF, 0xD8, 0xFF, 0xD9])
        .await
        .unwrap();
    lib.set_custom_value(
        book.id,
        "notes",
        CustomColumnValue::Text("Favorite reread".into()),
    )
    .await
    .unwrap();

    // Soft-delete moves book out of active catalog and into `.caltrash/`.
    let trashed = move_book_to_trash(&lib, book.id).await.unwrap();
    assert_eq!(trashed.id, book.id);
    assert_eq!(trashed.title, "Dune");
    assert_eq!(trashed.formats, vec!["TXT".to_string()]);
    assert!(lib.root().join(&trashed.trash_rel_path).is_dir());
    assert!(lib.list_books().await.unwrap().is_empty());

    let listed = list_trash(&lib).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, book.id);

    // Restore brings back original ID, metadata, files, cover, and custom column.
    let restored = restore_book_from_trash(&lib, book.id).await.unwrap();
    assert_eq!(restored.id, book.id);
    assert_eq!(restored.title, "Dune");
    assert_eq!(restored.authors, vec!["Frank Herbert"]);
    assert_eq!(restored.tags, vec!["Sci-Fi", "Classic"]);
    assert_eq!(restored.series.as_deref(), Some("Dune Chronicles"));
    assert_eq!(restored.publisher.as_deref(), Some("Chilton"));
    assert_eq!(restored.rating, Some(10));
    assert!(restored.has_cover);
    assert_eq!(restored.formats.len(), 1);
    assert_eq!(
        std::fs::read(&restored.formats[0].path).unwrap(),
        b"Fear is the mind-killer."
    );
    assert!(lib.get_cover_bytes(restored.id).await.unwrap().is_some());
    let custom_vals = lib.get_custom_values("notes").await.unwrap();
    assert_eq!(
        custom_vals.get(&restored.id),
        Some(&CustomColumnValue::Text("Favorite reread".into()))
    );
    assert!(list_trash(&lib).await.unwrap().is_empty());
    assert!(!lib.root().join(&trashed.trash_rel_path).exists());
}

#[tokio::test]
async fn fts_index_builder_feeds_library_search_fts() {
    let tmp = TempDir::new().unwrap();
    let lib = Library::create(tmp.path().join("lib")).await.unwrap();
    let book = lib.add_book(NewBook::new("Hyperion")).await.unwrap();

    let entry = index_book_fts_text(
        &lib,
        book.id,
        "epub",
        "The Shrike waited beside the Time Tombs on Hyperion.",
    )
    .await
    .unwrap();
    assert_eq!(entry.format, "EPUB");
    assert!(entry.chars_indexed > 10);

    let hits = lib.search_fts("Shrike", false, 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].book, book.id);
    assert_eq!(hits[0].format, "EPUB");

    // Re-indexing same (book, format) replaces content cleanly.
    index_book_fts_text(&lib, book.id, "epub", "A completely new passage about Endymion.")
        .await
        .unwrap();
    assert!(lib.search_fts("Shrike", false, 10).await.unwrap().is_empty());
    let updated_hits = lib.search_fts("Endymion", false, 10).await.unwrap();
    assert_eq!(updated_hits.len(), 1);
}
