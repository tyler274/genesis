#![deny(warnings)]

use std::collections::BTreeMap;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use genesis_db::{Library, NewBook};
use genesis_devices::{
    DeviceError, DeviceKind, LibraryBookTarget, MigrationOptions, TransferReason, apply_sync_plan,
    build_sync_plan, detect_devices_in, execute_migration, load_manifest, sha256_bytes,
    sha256_file, transfer_book,
};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use tempfile::TempDir;

fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<PathBuf, String>) {
        let mut entries: Vec<_> = fs::read_dir(cur)
            .expect("read_dir")
            .map(|e| e.expect("entry").path())
            .collect();
        entries.sort();
        for p in entries {
            let meta = fs::symlink_metadata(&p).expect("meta");
            if meta.file_type().is_dir() {
                walk(base, &p, out);
            } else if meta.file_type().is_file() {
                let rel = p.strip_prefix(base).expect("rel").to_path_buf();
                let (sha, _) = sha256_file(&p).expect("sha");
                out.insert(rel, sha);
            }
        }
    }
    let mut map = BTreeMap::new();
    walk(root, root, &mut map);
    map
}

fn make_simulated_mounts(base: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let kobo = base.join("kobo");
    fs::create_dir_all(kobo.join(".kobo")).expect("kobo dir");
    fs::write(kobo.join(".kobo/KoboReader.sqlite"), b"kobo-db").expect("kobo db");

    let kindle = base.join("kindle");
    fs::create_dir_all(kindle.join("documents")).expect("kindle docs");
    fs::create_dir_all(kindle.join("system")).expect("kindle sys");

    let generic = base.join("usb_reader");
    fs::create_dir_all(&generic).expect("generic dir");
    fs::write(generic.join(".calibre-device.json"), b"{}").expect("generic marker");

    (kobo, kindle, generic)
}

#[test]
fn detect_kobo_kindle_and_generic_in_temp_mount_root() {
    let mounts = TempDir::new().expect("tempdir");
    let (kobo, kindle, generic) = make_simulated_mounts(mounts.path());
    // Unrelated directory should be ignored.
    fs::create_dir_all(mounts.path().join("random_dir")).expect("random dir");

    let detected = detect_devices_in([mounts.path()]);
    assert_eq!(detected.len(), 3);

    let by_root: BTreeMap<_, _> = detected.into_iter().map(|d| (d.root.clone(), d)).collect();
    assert_eq!(by_root[&kobo].kind, DeviceKind::Kobo);
    assert_eq!(by_root[&kobo].books_dir, kobo.join("Books"));
    assert_eq!(by_root[&kindle].kind, DeviceKind::Kindle);
    assert_eq!(by_root[&kindle].books_dir, kindle.join("documents"));
    assert_eq!(by_root[&generic].kind, DeviceKind::Generic);
    assert_eq!(by_root[&generic].books_dir, generic);
}

#[test]
fn sync_plan_applies_checksum_verified_copies_and_preserves_unrelated_files() {
    let mounts = TempDir::new().expect("mounts");
    let lib_dir = TempDir::new().expect("lib");
    let (_kobo, kindle, _generic) = make_simulated_mounts(mounts.path());
    let device = detect_devices_in([&kindle]).into_iter().next().expect("kindle");

    let unrelated = device.books_dir.join("personal-notes.txt");
    fs::write(&unrelated, b"do not delete me").expect("unrelated");

    let src1 = lib_dir.path().join("dune.epub");
    let src2 = lib_dir.path().join("foundation.epub");
    fs::write(&src1, b"EPUB-DUNE-CONTENT").expect("src1");
    fs::write(&src2, b"EPUB-FOUNDATION-CONTENT").expect("src2");

    let books = vec![
        LibraryBookTarget {
            key: "uuid-dune".into(),
            book_id: 1,
            uuid: Some("uuid-dune".into()),
            title: "Dune".into(),
            authors: vec!["Frank Herbert".into()],
            collections: vec!["Sci-Fi".into()],
            format: "EPUB".into(),
            source_path: src1.clone(),
            relative_path: PathBuf::from("Frank Herbert/Dune.epub"),
        },
        LibraryBookTarget {
            key: "uuid-foundation".into(),
            book_id: 2,
            uuid: Some("uuid-foundation".into()),
            title: "Foundation".into(),
            authors: vec!["Isaac Asimov".into()],
            collections: vec!["Sci-Fi".into(), "Classics".into()],
            format: "EPUB".into(),
            source_path: src2.clone(),
            relative_path: PathBuf::from("Isaac Asimov/Foundation.epub"),
        },
    ];

    let mut manifest = load_manifest(&device).expect("load manifest");
    let plan = build_sync_plan(&device, &books, &manifest).expect("plan 1");
    assert_eq!(plan.to_copy.len(), 2);
    assert!(plan.to_copy.iter().all(|i| i.reason == TransferReason::New));

    let report = apply_sync_plan(&device, &plan, &mut manifest).expect("apply 1");
    assert_eq!(report.transferred.len(), 2);
    assert_eq!(fs::read(&unrelated).expect("unrelated read"), b"do not delete me");

    // Re-plan unchanged: everything is up to date.
    let manifest2 = load_manifest(&device).expect("reload manifest");
    let plan2 = build_sync_plan(&device, &books, &manifest2).expect("plan 2");
    assert!(plan2.to_copy.is_empty());
    assert!(plan2.to_update_metadata.is_empty());
    assert_eq!(plan2.up_to_date.len(), 2);

    // Corrupt one file on device and update collections on the other; remove book 2 from target list.
    fs::write(device.books_dir.join("Frank Herbert/Dune.epub"), b"CORRUPTED").expect("corrupt");
    let mut updated_books = vec![books[0].clone()];
    updated_books[0].collections.push("Favorites".into());
    let plan3 = build_sync_plan(&device, &updated_books, &manifest2).expect("plan 3");
    assert_eq!(plan3.to_copy.len(), 1);
    assert_eq!(plan3.to_copy[0].reason, TransferReason::ChecksumMismatch);
    assert_eq!(plan3.orphaned_on_device, vec!["uuid-foundation".to_string()]);

    let mut m3 = manifest2;
    apply_sync_plan(&device, &plan3, &mut m3).expect("apply 3");
    assert!(device.books_dir.join("Isaac Asimov/Foundation.epub").is_file());
    assert_eq!(
        fs::read(device.books_dir.join("Frank Herbert/Dune.epub")).expect("repaired"),
        b"EPUB-DUNE-CONTENT"
    );
    assert_eq!(fs::read(&unrelated).expect("unrelated kept"), b"do not delete me");
}

#[test]
fn transfer_book_rejects_traversal_symlinks_and_checksum_mismatch() {
    let mounts = TempDir::new().expect("mounts");
    let src_dir = TempDir::new().expect("src");
    let (kobo, _kindle, _generic) = make_simulated_mounts(mounts.path());
    let device = detect_devices_in([&kobo]).into_iter().next().expect("kobo");

    let src = src_dir.path().join("book.epub");
    fs::write(&src, b"GOOD-BOOK-DATA").expect("write src");

    // Path traversal / absolute paths rejected.
    assert!(matches!(
        transfer_book(&device, &src, Path::new("../escape.epub"), None),
        Err(DeviceError::UnsafePath(_))
    ));
    assert!(matches!(
        transfer_book(&device, &src, Path::new("/tmp/abs.epub"), None),
        Err(DeviceError::UnsafePath(_))
    ));

    #[cfg(unix)]
    {
        let outside = TempDir::new().expect("outside");
        // Symlink source rejected.
        let src_link = src_dir.path().join("link.epub");
        symlink(&src, &src_link).expect("symlink src");
        assert!(matches!(
            transfer_book(&device, &src_link, Path::new("ok.epub"), None),
            Err(DeviceError::SymlinkRejected(_))
        ));

        // Symlink destination directory escaping device root rejected.
        fs::create_dir_all(&device.books_dir).expect("books dir");
        let escape_dir = device.books_dir.join("evil");
        symlink(outside.path(), &escape_dir).expect("symlink dir");
        assert!(matches!(
            transfer_book(&device, &src, Path::new("evil/book.epub"), None),
            Err(DeviceError::SymlinkRejected(_))
        ));
    }

    // Expected checksum mismatch leaves existing file untouched and cleans temp files.
    let good_sha = sha256_bytes(b"GOOD-BOOK-DATA");
    let receipt = transfer_book(&device, &src, Path::new("Safe/Book.epub"), Some(&good_sha))
        .expect("good transfer");
    assert_eq!(receipt.sha256, good_sha);

    let err = transfer_book(
        &device,
        &src,
        Path::new("Safe/Book.epub"),
        Some("0000000000000000000000000000000000000000000000000000000000000000"),
    )
    .expect_err("checksum mismatch");
    assert!(matches!(err, DeviceError::ChecksumMismatch { .. }));
    assert_eq!(
        fs::read(device.books_dir.join("Safe/Book.epub")).expect("kept"),
        b"GOOD-BOOK-DATA"
    );
    let left_tmps: Vec<_> = fs::read_dir(device.books_dir.join("Safe"))
        .expect("read Safe")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(left_tmps.is_empty(), "temp files must be cleaned up");
}

#[tokio::test]
async fn migrate_dry_run_and_apply_preserve_source_and_verify_integrity() {
    let source_dir = TempDir::new().expect("source");
    let target_dir = TempDir::new().expect("target");
    let target_path = target_dir.path().join("migrated_lib");
    let src_epub_dir = TempDir::new().expect("epub src");
    let epub_path = src_epub_dir.path().join("neuromancer.epub");
    fs::write(&epub_path, b"FAKE-EPUB-NEUROMANCER").expect("write epub");

    let lib = Library::create(source_dir.path()).await.expect("create lib");
    let mut new_book = NewBook::new("Neuromancer");
    new_book.authors = vec!["William Gibson".into()];
    new_book.tags = vec!["Cyberpunk".into()];
    new_book.format_files = vec![epub_path];
    let rec = lib.add_book(new_book).await.expect("add book");
    lib.write_metadata_opf(rec.id).await.expect("write opf");

    // Insert a custom column definition to prove custom column inspection works via SeaORM.
    lib.db()
        .execute_raw(Statement::from_string(
            DbBackend::Sqlite,
            "INSERT INTO custom_columns (label, name, datatype, mark_for_delete, editable, display, is_multiple, normalized) \
             VALUES ('narrator', 'Narrator', 'text', 0, 1, '{}', 0, 1)"
                .to_string(),
        ))
        .await
        .expect("insert custom column");
    drop(lib);

    // Add a read-along JSON mark under `.voicebox/readalong/`.
    let ra_dir = source_dir.path().join(".voicebox/readalong");
    fs::create_dir_all(&ra_dir).expect("ra dir");
    fs::write(
        ra_dir.join("neuromancer.json"),
        r#"{"name":"Neuromancer","digest":"abc","ms":1234,"key":"p1","updated_at_ms":100}"#,
    )
    .expect("ra json");

    let before_snap = snapshot_tree(source_dir.path());

    // 1) Dry-run: source must remain byte-for-byte identical and target must not be created.
    let dry_opts = MigrationOptions {
        source: source_dir.path().to_path_buf(),
        target: target_path.clone(),
        apply: false,
        readalong_dir: None,
        rollback_dir: None,
    };
    let dry_report = execute_migration(&dry_opts).await.expect("dry run");
    assert!(!dry_report.applied);
    assert!(!target_path.exists());
    assert_eq!(dry_report.plan.book_count, 1);
    assert_eq!(dry_report.plan.format_count, 1);
    assert_eq!(dry_report.plan.opf_count, 1);
    assert_eq!(dry_report.plan.readalong_count, 1);
    assert_eq!(dry_report.plan.custom_columns.len(), 1);
    assert_eq!(dry_report.plan.custom_columns[0].label, "narrator");
    assert!(dry_report.plan.integrity_ok);
    assert_eq!(snapshot_tree(source_dir.path()), before_snap);

    // 2) Apply: verified copy, source still untouched, target opens cleanly via SeaORM.
    let apply_opts = MigrationOptions {
        apply: true,
        ..dry_opts.clone()
    };
    let apply_report = execute_migration(&apply_opts).await.expect("apply");
    assert!(apply_report.applied);
    assert_eq!(apply_report.target_book_count, Some(1));
    assert_eq!(apply_report.verified_files, apply_report.plan.files.len());
    assert_eq!(snapshot_tree(source_dir.path()), before_snap);

    let migrated_lib = Library::open(&target_path).await.expect("open migrated");
    let books = migrated_lib.list_books().await.expect("list migrated");
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].title, "Neuromancer");
    assert!(target_path.join(".voicebox/readalong/neuromancer.json").is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn migrate_rolls_back_existing_target_on_failure() {
    let source_dir = TempDir::new().expect("source");
    let target_dir = TempDir::new().expect("target");
    let rollback_dir = TempDir::new().expect("rollback");
    let src_epub_dir = TempDir::new().expect("epub src");
    let epub_path = src_epub_dir.path().join("solaris.epub");
    fs::write(&epub_path, b"FAKE-EPUB-SOLARIS").expect("write epub");

    let lib = Library::create(source_dir.path()).await.expect("create lib");
    let mut new_book = NewBook::new("Solaris");
    new_book.authors = vec!["Stanislaw Lem".into()];
    new_book.format_files = vec![epub_path];
    let rec = lib.add_book(new_book).await.expect("add book");
    lib.write_metadata_opf(rec.id).await.expect("write opf");
    drop(lib);

    // Pre-populate target with an existing metadata.db sentinel and plant a symlink at the
    // book's metadata.opf path so migration fails mid-way after copying metadata.db.
    fs::write(target_dir.path().join("metadata.db"), b"ORIGINAL-TARGET-DB").expect("sentinel db");
    let dst_book_dir = target_dir.path().join(&rec.path);
    fs::create_dir_all(&dst_book_dir).expect("dst book dir");
    symlink(
        source_dir.path().join("nonexistent"),
        dst_book_dir.join("metadata.opf"),
    )
    .expect("plant symlink");

    let opts = MigrationOptions {
        source: source_dir.path().to_path_buf(),
        target: target_dir.path().to_path_buf(),
        apply: true,
        readalong_dir: None,
        rollback_dir: Some(rollback_dir.path().to_path_buf()),
    };
    let err = execute_migration(&opts).await.expect_err("must roll back");
    assert!(
        matches!(err, DeviceError::RollbackTriggered { rollback_ok: true, .. }),
        "expected RollbackTriggered with rollback_ok=true, got {err:?}"
    );
    assert_eq!(
        fs::read(target_dir.path().join("metadata.db")).expect("restored db"),
        b"ORIGINAL-TARGET-DB"
    );
}
