#![deny(warnings)]

use std::collections::BTreeMap;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use genesis_db::{CustomColumnValue, Library, NewBook};
#[cfg(unix)]
use genesis_devices::DeviceError;
use genesis_devices::{
    FullBackupOptions, SwitchMode, backup_blobs, backup_files, create_full_db_backup,
    discover_python_calibre_libraries, inspect_full_db_backup, restore_full_db_backup,
    sha256_file, switch_from_python_calibre, verify_full_db_backup,
};
use sea_orm::sqlx::sqlite::SqliteConnectOptions;
use sea_orm::{ActiveModelTrait, EntityTrait, Set, SqlxSqliteConnector};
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

async fn seed_library(dir: &Path, title_prefix: &str, with_extras: bool) -> (Library, usize) {
    let epub_src = dir.join("_seed.epub");
    // Repetitive content so deflate compression clearly beats raw size.
    let epub_bytes = format!("{title_prefix} EPUB payload. ").repeat(256);
    fs::write(&epub_src, epub_bytes.as_bytes()).expect("write seed epub");

    let lib = Library::create(dir).await.expect("create library");
    let b1 = lib
        .add_book(NewBook {
            title: format!("{title_prefix} One"),
            authors: vec!["Ada Lovelace".into()],
            tags: vec!["sci-fi".into(), "classic".into()],
            series: Some("Chronicles".into()),
            series_index: Some(1.0),
            publisher: Some("Analytic Press".into()),
            comments: Some("First volume".into()),
            rating: Some(8),
            languages: vec!["eng".into()],
            format_files: vec![epub_src.clone()],
            ..Default::default()
        })
        .await
        .expect("add book 1");

    let b2 = lib
        .add_book(NewBook {
            title: format!("{title_prefix} Two"),
            authors: vec!["Grace Hopper".into()],
            tags: vec!["history".into()],
            format_files: vec![epub_src.clone()],
            ..Default::default()
        })
        .await
        .expect("add book 2");

    let cover_bytes = b"\xff\xd8\xff\xe0FAKE-JPEG-COVER-DATA-REPEAT-0123456789".to_vec();
    lib.set_cover_bytes(b1.id, &cover_bytes)
        .await
        .expect("set cover");

    if with_extras {
        lib.create_custom_column("narrator", "Narrator", "text", false, None)
            .await
            .expect("custom col");
        lib.set_custom_value(
            b1.id,
            "narrator",
            CustomColumnValue::Text("Clara Vance".into()),
        )
        .await
        .expect("set custom value");
        lib.set_virtual_library("scifi_shelf", "tags:sci-fi")
            .await
            .expect("set virtual library");
        lib.set_saved_search("favorites", "rating:>=8")
            .await
            .expect("set saved search");
        // Add a second copy of identical text content under book 2 so dedup triggers cleanly.
        let dup_note = format!("{title_prefix} shared release notes.\n").repeat(100);
        let b1_note = dir.join(&b1.path).join("notes.txt");
        let b2_note = dir.join(&b2.path).join("notes.txt");
        fs::write(&b1_note, dup_note.as_bytes()).expect("write b1 note");
        fs::write(&b2_note, dup_note.as_bytes()).expect("write b2 note");
    }

    let _ = fs::remove_file(&epub_src);
    let _ = lib.db().clone().close().await;
    (lib, 2)
}

#[tokio::test]
async fn discover_python_calibre_libraries_deduplicates_and_never_mutates_sources() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let config = tmp.path().join("config");
    let calibre_cfg = config.join("calibre");
    fs::create_dir_all(&calibre_cfg).expect("calibre cfg");

    let lib_global = home.join("Calibre Library");
    let lib_gui = home.join("CustomLib");
    let lib_docs = home.join("Documents").join("Calibre Library");
    let not_a_lib = home.join("Books").join("Calibre Library");
    fs::create_dir_all(&lib_global).expect("lib global");
    fs::create_dir_all(&lib_gui).expect("lib gui");
    fs::create_dir_all(&lib_docs).expect("lib docs");
    fs::create_dir_all(&not_a_lib).expect("not a lib");

    let _ = seed_library(&lib_global, "Global", true).await;
    let _ = seed_library(&lib_gui, "Gui", false).await;
    let _ = seed_library(&lib_docs, "Docs", false).await;

    // global.py.json points to lib_global (also a default dir -> must dedup to 1 entry).
    let global_json = serde_json::json!({
        "library_path": lib_global.to_string_lossy(),
    });
    fs::write(
        calibre_cfg.join("global.py.json"),
        serde_json::to_vec(&global_json).expect("json"),
    )
    .expect("write global.py.json");

    // gui.json lists lib_gui, lib_global (duplicate), missing path, and non-library dir.
    let gui_json = serde_json::json!({
        "library_usage_stats": {
            lib_gui.to_string_lossy().to_string(): 12,
            lib_global.to_string_lossy().to_string(): 99,
            home.join("Missing").to_string_lossy().to_string(): 1,
            not_a_lib.to_string_lossy().to_string(): 3,
        }
    });
    fs::write(
        calibre_cfg.join("gui.json"),
        serde_json::to_vec(&gui_json).expect("json"),
    )
    .expect("write gui.json");

    let snap_global_before = snapshot_tree(&lib_global);
    let snap_gui_before = snapshot_tree(&lib_gui);
    let snap_docs_before = snapshot_tree(&lib_docs);

    let found = discover_python_calibre_libraries(Some(&home), Some(&config)).await;
    assert_eq!(found.len(), 3, "expected 3 unique valid libraries: {found:?}");

    let by_name: BTreeMap<_, _> = found.iter().map(|l| (l.name.as_str(), l)).collect();
    let g = by_name["Calibre Library"];
    let docs_canon = lib_docs.canonicalize().expect("canon docs");
    let global_canon = lib_global.canonicalize().expect("canon global");
    let global_entry = found.iter().find(|l| l.path == global_canon).expect("global entry");
    let docs_entry = found.iter().find(|l| l.path == docs_canon).expect("docs entry");
    let gui_entry = by_name["CustomLib"];

    assert_eq!(global_entry.source_hint, "global.py.json");
    assert_eq!(global_entry.book_count, 2);
    assert_eq!(global_entry.format_counts.get("EPUB"), Some(&2));
    assert_eq!(global_entry.custom_column_count, 1);
    assert_eq!(global_entry.virtual_library_count, 1);
    assert_eq!(global_entry.saved_search_count, 1);
    assert!(global_entry.total_bytes > 0);
    assert!(g.book_count == 2);

    assert_eq!(gui_entry.source_hint, "gui.json");
    assert_eq!(gui_entry.book_count, 2);

    assert_eq!(docs_entry.source_hint, "default_dir");
    assert_eq!(docs_entry.book_count, 2);

    // Strictly read-only guarantee: every file hash in every source library is unchanged.
    assert_eq!(snapshot_tree(&lib_global), snap_global_before);
    assert_eq!(snapshot_tree(&lib_gui), snap_gui_before);
    assert_eq!(snapshot_tree(&lib_docs), snap_docs_before);
}

#[tokio::test]
async fn switch_safe_copy_and_in_place_with_backup_leave_source_untouched() {
    let tmp = TempDir::new().expect("tempdir");
    let source = tmp.path().join("Python Calibre");
    let safe_target = tmp.path().join("Calibre RS Copy");
    let backup_dir = tmp.path().join("backups");
    fs::create_dir_all(&source).expect("source dir");

    let _ = seed_library(&source, "SwitchTest", true).await;
    let source_before = snapshot_tree(&source);

    // 1. SafeCopyMigrate
    let copy_report = switch_from_python_calibre(
        &source,
        &safe_target,
        SwitchMode::SafeCopyMigrate,
        None,
    )
    .await
    .expect("safe copy migrate");

    assert_eq!(copy_report.mode, SwitchMode::SafeCopyMigrate);
    assert!(copy_report.backup_path.is_none());
    assert!(copy_report.migration_report.is_some());
    assert_eq!(copy_report.verified_book_count, 2);
    assert_eq!(snapshot_tree(&source), source_before);

    let migrated_lib = Library::open(&safe_target).await.expect("open migrated");
    assert_eq!(migrated_lib.list_books().await.expect("books").len(), 2);
    let _ = migrated_lib.db().clone().close().await;

    // 2. InPlaceWithBackup
    let inplace_report = switch_from_python_calibre(
        &source,
        &source,
        SwitchMode::InPlaceWithBackup,
        Some(&backup_dir),
    )
    .await
    .expect("in-place with backup");

    assert_eq!(inplace_report.mode, SwitchMode::InPlaceWithBackup);
    assert_eq!(inplace_report.verified_book_count, 2);
    let bp = inplace_report.backup_path.expect("backup path created");
    assert!(bp.is_file());
    assert!(bp.starts_with(&backup_dir));
    assert!(bp.to_string_lossy().ends_with(".genesis-backup.db"));

    let verification = verify_full_db_backup(&bp).await.expect("verify backup");
    assert!(verification.ok, "unexpected errors: {:?}", verification.errors);

    // Source remains 100% byte-for-byte identical.
    assert_eq!(snapshot_tree(&source), source_before);
}

#[tokio::test]
async fn full_db_backup_dedup_compress_verify_tamper_and_lossless_restore() {
    let tmp = TempDir::new().expect("tempdir");
    let lib_dir = tmp.path().join("library");
    let state_dir = tmp.path().join("state");
    let backup_path = tmp.path().join("full.genesis-backup.db");
    let restore_lib = tmp.path().join("restored_lib");
    let restore_state = tmp.path().join("restored_state");

    fs::create_dir_all(&lib_dir).expect("lib dir");
    fs::create_dir_all(state_dir.join("voices")).expect("voices dir");
    fs::create_dir_all(state_dir.join("annotations")).expect("annotations dir");

    let _ = seed_library(&lib_dir, "BackupTest", true).await;

    // Add read-along sidecar in library.
    fs::create_dir_all(lib_dir.join("readalong")).expect("readalong dir");
    let readalong_bytes = br#"{"marks":[{"chapter":1,"offset_ms":42000}]}"#;
    fs::write(lib_dir.join("readalong/book1.json"), readalong_bytes).expect("readalong");

    // Add state files: state DB, Whispersync marks, annotations, user voice, and secrets.
    let state_db_bytes = b"SQLITE-STATE-PAYLOAD-".repeat(64);
    fs::write(state_dir.join("reader_state.db"), &state_db_bytes).expect("state db");
    let whispersync_bytes = br#"{"book_uuid":"u1","position_ms":123456,"device":"kobo"}"#;
    fs::write(state_dir.join("whispersync_positions.json"), whispersync_bytes)
        .expect("whispersync");
    let ann_bytes = br#"[{"quote":"To be or not","note":"great line"}]"#;
    fs::write(state_dir.join("annotations/book1.json"), ann_bytes).expect("annotations");
    let voice_bytes = b"USER-VOICE-CLONE-PROFILE-DATA".repeat(16);
    fs::write(state_dir.join("voices/narrator_en.bin"), &voice_bytes).expect("voice");

    // Secret files that MUST be excluded when exclude_secrets = true.
    fs::write(state_dir.join("jwt_secret.key"), b"SUPER-SECRET-JWT").expect("jwt");
    fs::write(state_dir.join(".env"), b"API_KEY=do-not-backup").expect("env");
    fs::write(state_dir.join("auth.json"), br#"{"token":"secret"}"#).expect("auth");

    let lib_before = snapshot_tree(&lib_dir);
    let state_before = snapshot_tree(&state_dir);

    let report = create_full_db_backup(
        &lib_dir,
        &backup_path,
        &FullBackupOptions {
            include_state_dir: Some(state_dir.clone()),
            include_user_voices: true,
            exclude_secrets: true,
            compress_blobs: true,
            notes: Some("nightly test snapshot".into()),
        },
    )
    .await
    .expect("create full backup");

    assert!(backup_path.is_file());
    assert_eq!(report.summary.schema_version, 1);
    assert_eq!(report.summary.book_count, 2);
    assert!(report.summary.includes_state);
    assert!(report.summary.includes_voices);
    assert_eq!(report.summary.notes.as_deref(), Some("nightly test snapshot"));

    // Content-addressed dedup must have merged the duplicate EPUB and duplicate notes.txt.
    assert!(
        report.summary.unique_blob_count < report.summary.file_count,
        "expected dedup: unique={} file_count={}",
        report.summary.unique_blob_count,
        report.summary.file_count
    );
    assert!(report.summary.dedup_saved_bytes > 0);
    assert!(report.summary.stored_bytes < report.summary.uncompressed_bytes);

    // Check at least one blob used deflate compression and actually shrank.
    let conn = {
        let pool = sea_orm::sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().filename(&backup_path).read_only(true))
            .await
            .expect("open backup");
        SqlxSqliteConnector::from_sqlx_sqlite_pool(pool)
    };
    let blobs = backup_blobs::Entity::find().all(&conn).await.expect("blobs");
    assert!(
        blobs
            .iter()
            .any(|b| b.compression == "deflate" && b.stored_size < b.original_size),
        "expected at least one deflated blob"
    );
    let files = backup_files::Entity::find().all(&conn).await.expect("files");
    assert!(
        !files.iter().any(|f| f.relative_path.contains("jwt_secret")
            || f.relative_path.ends_with(".env")
            || f.relative_path.ends_with("auth.json")),
        "secrets must be excluded from backup_files"
    );
    conn.close().await.expect("close");

    // Source dirs untouched.
    assert_eq!(snapshot_tree(&lib_dir), lib_before);
    assert_eq!(snapshot_tree(&state_dir), state_before);

    // Inspect matches create report.
    let inspected = inspect_full_db_backup(&backup_path).await.expect("inspect");
    assert_eq!(inspected, report.summary);

    // Verify PASS.
    let verify_ok = verify_full_db_backup(&backup_path).await.expect("verify ok");
    assert!(verify_ok.ok, "errors: {:?}", verify_ok.errors);
    assert!(verify_ok.integrity_ok);
    assert!(verify_ok.manifest_ok);
    assert_eq!(verify_ok.blobs_checked, report.summary.unique_blob_count);
    assert_eq!(verify_ok.files_checked, report.summary.file_count);

    // Restore into fresh directories.
    let restored = restore_full_db_backup(
        &backup_path,
        &restore_lib,
        Some(&restore_state),
        false,
    )
    .await
    .expect("restore");
    assert_eq!(restored.verified_book_count, 2);
    assert_eq!(restored.restored_state_dir.as_deref(), Some(restore_state.as_path()));
    assert_eq!(snapshot_tree(&restore_lib), lib_before);

    // Verify restored state files & voices match byte-for-byte, and secrets are absent.
    assert_eq!(fs::read(restore_state.join("reader_state.db")).expect("state db"), state_db_bytes);
    assert_eq!(
        fs::read(restore_state.join("whispersync_positions.json")).expect("ws"),
        whispersync_bytes
    );
    assert_eq!(
        fs::read(restore_state.join("annotations/book1.json")).expect("ann"),
        ann_bytes
    );
    assert_eq!(
        fs::read(restore_state.join("voices/narrator_en.bin")).expect("voice"),
        voice_bytes
    );
    assert!(!restore_state.join("jwt_secret.key").exists());
    assert!(!restore_state.join(".env").exists());
    assert!(!restore_state.join("auth.json").exists());

    // Restoring into non-empty dir with overwrite=false must fail.
    let refuse = restore_full_db_backup(&backup_path, &restore_lib, Some(&restore_state), false).await;
    assert!(refuse.is_err());

    // Excluding user voices skips voice files.
    let no_voices_path = tmp.path().join("no_voices.genesis-backup.db");
    let no_voices_report = create_full_db_backup(
        &lib_dir,
        &no_voices_path,
        &FullBackupOptions {
            include_state_dir: Some(state_dir.clone()),
            include_user_voices: false,
            exclude_secrets: true,
            compress_blobs: true,
            notes: None,
        },
    )
    .await
    .expect("no voices backup");
    assert!(no_voices_report.summary.includes_state);
    assert!(!no_voices_report.summary.includes_voices);

    // Tamper 1 byte inside backup_blobs.data -> verify & restore MUST FAIL CLOSED.
    let tampered = tmp.path().join("tampered.genesis-backup.db");
    fs::copy(&backup_path, &tampered).expect("copy tamper");
    {
        let pool = sea_orm::sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().filename(&tampered))
            .await
            .expect("open tamper");
        let conn = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);
        let first = backup_blobs::Entity::find()
            .one(&conn)
            .await
            .expect("find")
            .expect("blob");
        let mut flipped = first.data.clone();
        flipped[0] ^= 0x01;
        let mut active: backup_blobs::ActiveModel = first.into();
        active.data = Set(flipped);
        active.update(&conn).await.expect("update tampered blob");
        conn.close().await.expect("close tamper");
    }

    let verify_bad = verify_full_db_backup(&tampered).await.expect("verify bad");
    assert!(!verify_bad.ok, "tampered backup must fail verification");
    assert!(!verify_bad.errors.is_empty());

    let tamper_restore_dir = tmp.path().join("tamper_restore");
    let restore_bad = restore_full_db_backup(&tampered, &tamper_restore_dir, None, false).await;
    assert!(restore_bad.is_err(), "tampered backup restore must fail closed");
    assert!(!tamper_restore_dir.exists(), "must not create target on failed verify");
}

#[tokio::test]
async fn full_db_backup_rejects_symlinks_and_traversal_entries() {
    let tmp = TempDir::new().expect("tempdir");
    let lib_dir = tmp.path().join("lib");
    fs::create_dir_all(&lib_dir).expect("lib dir");

    let _ = seed_library(&lib_dir, "SymlinkTest", false).await;
    let backup_path = tmp.path().join("symlink.genesis-backup.db");

    #[cfg(unix)]
    {
        let outside = tmp.path().join("outside.txt");
        fs::write(&outside, b"outside secret").expect("outside");
        symlink(&outside, lib_dir.join("evil_link.txt")).expect("symlink");

        let err = create_full_db_backup(&lib_dir, &backup_path, &FullBackupOptions::default())
            .await
            .expect_err("must reject symlink");
        assert!(matches!(err, DeviceError::SymlinkRejected(_)), "got {err:?}");
        assert!(!backup_path.exists());

        // Remove symlink before running the traversal-entry check below.
        fs::remove_file(lib_dir.join("evil_link.txt")).expect("rm symlink");
    }

    // Create clean backup, then inject traversal path into backup_files.
    create_full_db_backup(&lib_dir, &backup_path, &FullBackupOptions::default())
        .await
        .expect("clean backup");

    {
        let pool = sea_orm::sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().filename(&backup_path))
            .await
            .expect("open backup");
        let conn = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);
        let first = backup_files::Entity::find()
            .one(&conn)
            .await
            .expect("find file")
            .expect("file");
        let mut active: backup_files::ActiveModel = first.into();
        active.relative_path = Set("../escape.txt".to_string());
        active.update(&conn).await.expect("inject traversal");
        conn.close().await.expect("close");
    }

    let check = verify_full_db_backup(&backup_path).await.expect("verify traversal");
    assert!(!check.ok);
    assert!(check.errors.iter().any(|e| e.contains("unsafe relative_path")));

    let out_dir = tmp.path().join("traversal_out");
    let res = restore_full_db_backup(&backup_path, &out_dir, None, false).await;
    assert!(res.is_err());
    assert!(!out_dir.exists());
}
