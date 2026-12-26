#![deny(warnings)]
//! Pure-Rust Calibre 9.x library database engine backed by typed SeaORM 2.0 entities.

pub mod bulk;
pub mod calibre_parity_ext;
pub mod connect;
pub mod custom_columns;
pub mod entities;
pub mod error;
pub mod fts_index;
pub mod library;
pub mod notes;
pub mod opf;
pub mod prefs_schema;
pub mod schema;
pub mod search;
pub mod text;
pub mod trash;

pub use bulk::{
    BulkMetadataPatch, BulkReplaceChange, BulkTextField, DuplicateGroup, DuplicateKind,
    bulk_edit_metadata, bulk_regex_replace, find_duplicates, format_save_template, library_uuid,
};
pub use calibre_parity_ext::{
    LibraryHealthReport, MapperAction, MapperRule, TagBrowserCategory, TagBrowserItem,
    apply_author_mapper, apply_tag_mapper, build_tag_browser_tree, check_library,
    copy_books_to_library, delete_saved_search, eval_calibre_template, export_catalog_bibtex,
    export_catalog_csv, export_catalog_epub, export_catalog_xml, find_similar_books,
    list_saved_searches, mark_books, marked_book_ids, pick_random_book, save_search,
    transform_mapper_values,
};
pub use custom_columns::{CustomColumn, CustomColumnValue};
pub use error::{Error, Result};
pub use fts_index::{FtsIndexEntry, ensure_fts_database, ensure_fts_schema, index_book_fts_text};
pub use library::{BookRecord, FormatInfo, IntegrityReport, Library, MetadataUpdate, NewBook};
pub use notes::{
    CategoryNote, delete_note, ensure_notes_database, ensure_notes_schema, get_note, list_notes,
    normalize_note_category, normalize_note_item, search_notes, set_note, strip_note_markup,
};
pub use opf::{render_metadata_opf, write_opf_atomic};
pub use prefs_schema::{
    AddingPreferences, AutomergePolicy, CalibrePreferencesBundle, ColorRuleOperator,
    ColumnColorRule, ConversionPreferences, EmailDeliveryPreferences, EmailProfile, MASKED_SECRET,
    MetadataManagement, MetadataSourceConfig, PREFS_BUNDLE_KEY, PageSetupProfile, PlugboardRule,
    SavingPreferences, SendingPreferences, VisibleColumnConfig, apply_plugboards,
    count_matching_plugboards, delete_custom_column, eval_template_with_stored,
    load_preferences_bundle, mask_email_secrets, merge_preferences_patch, reset_preferences_bundle,
    save_preferences_bundle, validate_preferences_bundle,
};
pub use search::{FtsHit, SearchExpr, SearchField, build_fts5_query, compile_expr, compile_search, parse_search};
pub use trash::{TrashedBook, list_trash, move_book_to_trash, restore_book_from_trash};
