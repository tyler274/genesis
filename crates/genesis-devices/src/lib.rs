#![deny(warnings)]
//! E-reader device detection, checksum-verified sync, and zero-loss library migration.

pub mod calibre_switch;
pub mod detect;
pub mod error;
pub mod full_db_backup;
pub mod kindle;
pub mod media_servers;
pub mod migrate;
pub mod openaudible;
pub mod portable;
pub mod sync;

pub use calibre_switch::{
    DiscoveredCalibreLibrary, SwitchMode, SwitchReport, discover_python_calibre_libraries,
    switch_from_python_calibre,
};
pub use detect::{
    DEVICE_MANIFEST_FILENAME, DetectedDevice, DeviceKind, LEGACY_DEVICE_MANIFEST_FILENAME,
    detect_device, detect_devices_in,
};
pub use error::{DeviceError, Result};
pub use full_db_backup::{
    FULL_BACKUP_SCHEMA_VERSION, FullBackupOptions, FullBackupReport, FullBackupSummary,
    FullBackupVerification, FullRestoreReport, backup_blobs, backup_files, backup_manifest,
    create_full_db_backup, inspect_full_db_backup, restore_full_db_backup, verify_full_db_backup,
};
pub use kindle::{
    CALIBRE_POSITION_FILENAME, CLIPPING_DELIMITER, ClippingKind, KINDLE_CLIPPINGS_PREF_PREFIX,
    KindleClipping, KindleExportReport, KindleImportReport, KindlePositionSidecar,
    export_to_kindle, format_my_clippings, import_from_kindle, load_imported_clippings,
    parse_my_clippings,
};
pub use media_servers::{
    AudiobookshelfConnector, EmbyConnector, JellyfinConnector, KavitaConnector, KomgaConnector,
    MediaServerConfig, MediaServerConnector, MediaServerError, MediaServerKind, MediaSyncEngine,
    MediaSyncReport, NfoExportReport, PlexConnector, ProgressPushRequest, RemoteLibrary,
    RemoteMediaItem, RemoteMediaKind, ServerProbeResult, SyncDirection, TICKS_PER_MS,
    build_connector, export_for_media_server, ms_to_ticks, ticks_to_ms,
};
pub use migrate::{
    CustomColumnInfo, MigrationFileCategory, MigrationFileEntry, MigrationOptions, MigrationPlan,
    MigrationReport, execute_migration, plan_migration,
};
pub use openaudible::{
    FlattenedChapter, OA_META_PREF_PREFIX, OpenAudibleBook, OpenAudibleChapter,
    OpenAudibleExportReport, OpenAudibleFile, OpenAudibleImportReport, OpenAudiblePositionEntry,
    StoredOpenAudibleMeta, export_openaudible_library, flatten_chapters,
    import_openaudible_library, load_stored_oa_meta, parse_books_json, parse_books_json_file,
};
pub use portable::{
    PORTABLE_ANNOTATIONS_PREF_PREFIX, PORTABLE_SCHEMA_VERSION, PortableAnnotation,
    PortableExportReport, PortableImportReport, export_portable_archive, import_portable_archive,
    load_portable_annotations,
};
pub use sync::{
    DeviceBookEntry, DeviceManifest, LibraryBookTarget, MANIFEST_SCHEMA_VERSION, MetadataSyncItem,
    SyncPlan, SyncReport, TransferItem, TransferReason, TransferReceipt, apply_sync_plan,
    build_sync_plan, load_manifest, reject_symlinks_under, save_manifest_atomic, sha256_bytes,
    sha256_file, transfer_book, validate_relative_path,
};
