#![deny(warnings)]
//! `genesis-db` — Pure-Rust Calibre library CLI backed by `genesis-db` (SeaORM 2.0).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use genesis_cli::tier2::{
    AddCustomColumnArgs, AddFormatArgs, AnnotationsArgs, CustomColumnsArgs, EmbedMetadataArgs,
    FtsSearchArgs, ListCategoriesArgs, RemoveFormatArgs, SetCustomArgs, ShowMetadataArgs,
    VirtualLibrariesArgs, cmd_add_custom_column, cmd_add_format, cmd_annotations,
    cmd_custom_columns, cmd_embed_metadata, cmd_fts_search, cmd_list_categories,
    cmd_remove_format, cmd_set_custom, cmd_show_metadata, cmd_virtual_libraries,
};
use genesis_cli::{
    parse_id_list, parse_identifier, parse_identifiers_csv, sanitize_filename, split_authors,
    split_csv,
};
use genesis_db::{
    BookRecord, Library, MetadataUpdate, NewBook, check_library, delete_saved_search,
    export_catalog_bibtex, export_catalog_csv, export_catalog_epub, export_catalog_xml,
    list_saved_searches, render_metadata_opf, save_search,
};
use genesis_devices::{
    FullBackupOptions, MediaServerConfig, MediaServerKind, MediaSyncEngine, SyncDirection,
    build_connector, create_full_db_backup, discover_python_calibre_libraries,
    export_for_media_server, inspect_full_db_backup, restore_full_db_backup,
    verify_full_db_backup,
};
use genesis_formats::{
    EpubMetadataUpdate, check_epub_book, inspect_epub_entries, pack_mihon_chapter_dir_to_cbz,
    parse_file, polish_epub_bytes, read_epub_entry, scan_mihon_local_source, smarten_punctuation,
    write_epub_entry,
};
use genesis_i18n::{
    DEFAULT_GEMINI_MODEL, GeminiTranslator, TranslationBackend, TranslationRequest,
    WORLD_LANGUAGES, global_population_coverage_pct,
};
use genesis_reader::AnchorStore;
use genesis_studio::voice_cloning::{
    DEFAULT_CLONE_GAP_MS, DEFAULT_CLONE_SAMPLE_RATE, DecodedVoiceSample, combine_voice_samples,
    decode_wav_mono,
};
use genesis_studio::{
    AiCoverStudio, BookMetadataSnapshot, BookResearchBackend, CoverArtBrief,
    CoverGenBackendChoice, CoverGenConfig, CoverGenRequest, CoverGenerator, CoverStylePreset,
    DEFAULT_OLLAMA_URL, MAX_EXCERPT_CHARS, OllamaBookResearcher, OllamaClient, OpenLibraryLookup,
    QWEN4_UNCENSORED_OLLAMA_TAG, ResearchApplySelection, detect_metadata_gaps,
};
use clap::{Args, Parser, Subcommand};
use serde_json::{Map, Value, json};

const ALL_FIELDS: &[&str] = &[
    "author_sort",
    "authors",
    "comments",
    "cover",
    "formats",
    "identifiers",
    "isbn",
    "languages",
    "last_modified",
    "pubdate",
    "publisher",
    "rating",
    "series",
    "series_index",
    "size",
    "tags",
    "timestamp",
    "title",
    "title_sort",
    "uuid",
];

const SETTABLE_FIELDS: &[&str] = &[
    "title",
    "authors",
    "tags",
    "series",
    "series_index",
    "publisher",
    "comments",
    "identifiers",
    "isbn",
];

#[derive(Debug, Parser)]
#[command(
    name = "genesis-db",
    version,
    about = "Pure-Rust Calibre library CLI backed by typed SeaORM 2.0"
)]
struct Cli {
    /// Path to the library directory containing metadata.db (also accepts legacy `CALIBRE_LIBRARY_PATH`).
    #[arg(
        long = "library-path",
        visible_alias = "with-library",
        global = true,
        env = "GENESIS_LIBRARY_PATH"
    )]
    library_path: Option<PathBuf>,

    /// Emit clean linear plain text without decorative formatting or color escapes for screen readers.
    #[arg(long = "screen-reader", visible_alias = "plain", global = true)]
    screen_reader: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// List the books available in the calibre database.
    List(ListArgs),
    /// Search the library, returning comma-separated matching book IDs.
    Search(SearchArgs),
    /// Add books to the database (initializing metadata.db if absent).
    Add(AddArgs),
    /// Remove books identified by comma-separated IDs or half-open ranges.
    Remove(RemoveArgs),
    /// Export book format files (and sidecar metadata.opf) to disk.
    Export(ExportArgs),
    /// Set metadata fields on a book.
    #[command(name = "set_metadata", alias = "set-metadata")]
    SetMetadata(SetMetadataArgs),
    /// Check library database and filesystem integrity.
    #[command(name = "check_library", alias = "check-library")]
    CheckLibrary(CheckLibraryArgs),
    /// Research missing book metadata using local Ollama (Qwen4 by default).
    Research(ResearchArgs),
    /// Generate an AI or procedural book cover (with screen-reader alt text).
    #[command(name = "generate-cover", alias = "generate_cover")]
    GenerateCover(GenerateCoverArgs),
    /// Combine one or more WAV samples into a normalized dual-engine voice clone prompt.
    #[command(name = "clone-voice", alias = "clone_voice")]
    CloneVoice(CloneVoiceArgs),
    /// Sync reading progress or export NFO metadata for a home media server.
    #[command(name = "media-sync", alias = "media_sync")]
    MediaSync(MediaSyncArgs),
    /// Translate a book passage using Gemini (`gemini-4-neon` default).
    #[command(name = "translate-book", alias = "translate_book")]
    TranslateBook(TranslateBookArgs),
    /// List supported world languages and global population coverage.
    Languages(LanguagesArgs),
    /// Export the library catalog as CSV, BibTeX, XML, or EPUB.
    Catalog(CatalogArgs),
    /// Manage saved searches stored in the Calibre library database.
    #[command(name = "saved-searches", alias = "saved_searches")]
    SavedSearches(SavedSearchesArgs),
    /// Inspect, read, edit, smarten, or check an EPUB file inside the library.
    #[command(name = "tweak-epub", alias = "tweak_epub")]
    TweakEpub(TweakEpubArgs),
    /// Discover existing Python Calibre libraries read-only on this machine.
    #[command(name = "discover-calibre", alias = "discover_calibre")]
    DiscoverCalibre(DiscoverCalibreArgs),
    /// Create, inspect, verify, or restore single-file `.genesis-backup.db` full backups (also accepts legacy `.calibre-backup.db`).
    Backup(BackupArgs),
    /// Show metadata for a single book (text, OPF XML, or JSON).
    #[command(name = "show_metadata", alias = "show-metadata")]
    ShowMetadata(ShowMetadataArgs),
    /// List custom columns defined in the library.
    #[command(name = "custom_columns", alias = "custom-columns")]
    CustomColumns(CustomColumnsArgs),
    /// Add a new custom column to the library database.
    #[command(name = "add_custom_column", alias = "add-custom-column")]
    AddCustomColumn(AddCustomColumnArgs),
    /// Set a custom column value for a book.
    #[command(name = "set_custom", alias = "set-custom")]
    SetCustom(SetCustomArgs),
    /// Attach or replace a format file on an existing book.
    #[command(name = "add_format", alias = "add-format")]
    AddFormat(AddFormatArgs),
    /// Remove a format from an existing book.
    #[command(name = "remove_format", alias = "remove-format")]
    RemoveFormat(RemoveFormatArgs),
    /// List Tag Browser categories and item counts.
    #[command(name = "list_categories", alias = "list-categories")]
    ListCategories(ListCategoriesArgs),
    /// Embed current database metadata (and cover) into book format files and metadata.opf.
    #[command(name = "embed_metadata", alias = "embed-metadata")]
    EmbedMetadata(EmbedMetadataArgs),
    /// Full-text search across `full-text-search.db` (and optionally `annotations_fts`).
    #[command(name = "fts_search", alias = "fts-search")]
    FtsSearch(FtsSearchArgs),
    /// List or search annotations stored in `metadata.db`.
    Annotations(AnnotationsArgs),
    /// List, create, delete, or query virtual libraries.
    #[command(name = "virtual_libraries", alias = "virtual-libraries")]
    VirtualLibraries(VirtualLibrariesArgs),
    /// List, get, set, delete, or search category-item notes in `.calnotes/notes.db`.
    Notes(genesis_cli::tier2::NotesArgs),
    /// Scan a Mihon Local Source directory, optionally pack loose chapters to CBZ, and import into a library.
    #[command(name = "import-mihon-local", alias = "import_mihon_local")]
    ImportMihonLocal(ImportMihonLocalArgs),
}

#[derive(Debug, Args)]
struct ImportMihonLocalArgs {
    /// Path to the Mihon Local Source root directory.
    #[arg(long)]
    source: PathBuf,
    /// Target Calibre library directory (initialized if absent).
    #[arg(long)]
    library: PathBuf,
    /// Scan and report without packing CBZ files or modifying the library.
    #[arg(long = "dry-run")]
    dry_run: bool,
    /// Output directory where loose image chapter folders are packed to CBZ archives.
    #[arg(long = "pack-loose-dir")]
    pack_loose_dir: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct DiscoverCalibreArgs {
    /// Override home directory to scan for default Calibre libraries.
    #[arg(long)]
    home: Option<PathBuf>,
    /// Override XDG config directory to scan for `calibre/global.py.json` and `gui.json`.
    #[arg(long)]
    config: Option<PathBuf>,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    for_machine: bool,
}

#[derive(Debug, Args)]
struct BackupArgs {
    #[command(subcommand)]
    action: BackupAction,
}

#[derive(Debug, Subcommand)]
enum BackupAction {
    /// Create a verified single-file `.genesis-backup.db` archive of the library.
    Create(BackupCreateArgs),
    /// Inspect summary metadata inside a `.genesis-backup.db` (or legacy `.calibre-backup.db`) archive.
    Inspect(BackupFileArgs),
    /// Verify SQLite integrity, blob SHA-256 digests, and manifest seal of a backup archive.
    Verify(BackupFileArgs),
    /// Restore a `.genesis-backup.db` (or legacy `.calibre-backup.db`) archive into target library (and optional state) directories.
    Restore(BackupRestoreArgs),
}

#[derive(Debug, Args)]
struct BackupCreateArgs {
    /// Destination path for the `.genesis-backup.db` file.
    #[arg(long = "out")]
    out_path: PathBuf,
    /// Optional server/app state directory (positions, annotations, preferences, voices).
    #[arg(long = "state-dir")]
    state_dir: Option<PathBuf>,
    /// Exclude user voice profile audio when backing up state.
    #[arg(long = "no-voices")]
    no_voices: bool,
    /// Optional notes recorded in the backup manifest.
    #[arg(long)]
    notes: Option<String>,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    for_machine: bool,
}

#[derive(Debug, Args)]
struct BackupFileArgs {
    /// Path to the `.genesis-backup.db` (or legacy `.calibre-backup.db`) file.
    backup_path: PathBuf,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    for_machine: bool,
}

#[derive(Debug, Args)]
struct BackupRestoreArgs {
    /// Path to the `.genesis-backup.db` (or legacy `.calibre-backup.db`) file.
    backup_path: PathBuf,
    /// Target directory to restore the Calibre library into.
    #[arg(long = "target-library")]
    target_library: PathBuf,
    /// Optional target directory to restore state files (positions, voices, etc.) into.
    #[arg(long = "target-state")]
    target_state: Option<PathBuf>,
    /// Allow overwriting existing files inside target directories.
    #[arg(long)]
    overwrite: bool,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    for_machine: bool,
}

#[derive(Debug, Args)]
struct CloneVoiceArgs {
    /// Human-readable voice name.
    #[arg(long)]
    name: String,
    /// One or more input WAV files to combine.
    #[arg(long = "sample", required = true)]
    samples: Vec<PathBuf>,
    /// Optional matching transcript for each sample (or single shared text).
    #[arg(long = "transcript")]
    transcripts: Vec<String>,
    /// Destination directory for `composite.wav` and `voice.json`.
    #[arg(long = "out-dir")]
    out_dir: PathBuf,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    for_machine: bool,
}

#[derive(Debug, Args)]
struct MediaSyncArgs {
    /// Media server kind (jellyfin|emby|plex|audiobookshelf|kavita|komga).
    #[arg(long)]
    kind: String,
    /// Base URL for the media server (not required with --export-nfo-dir only).
    #[arg(long = "url", default_value = "")]
    url: String,
    /// API token for the media server.
    #[arg(long = "token", env = "MEDIA_SERVER_TOKEN", default_value = "")]
    token: String,
    /// Optional remote user ID.
    #[arg(long = "user-id")]
    user_id: Option<String>,
    /// Sync direction (two_way|pull_only|push_only).
    #[arg(long, default_value = "two_way")]
    direction: String,
    /// Anchor store JSON path.
    #[arg(long = "anchors", default_value = ".genesis-anchors.json")]
    anchors: PathBuf,
    /// Optional directory to export NFO/metadata.json files instead of syncing.
    #[arg(long = "export-nfo-dir")]
    export_nfo_dir: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct TranslateBookArgs {
    /// Book ID in the library.
    book_id: i64,
    /// Target BCP-47 language code (e.g. ja, he, es, ar).
    #[arg(long = "to")]
    target_lang: String,
    /// Optional passage text (if omitted, uses book title/description).
    #[arg(long)]
    text: Option<String>,
    /// Gemini model identifier.
    #[arg(long, default_value = DEFAULT_GEMINI_MODEL)]
    model: String,
    /// Include furigana/ruby reading hints for CJK languages.
    #[arg(long)]
    furigana: bool,
    /// Include vowelization (niqqud/tashkeel) for Semitic scripts.
    #[arg(long)]
    vocalization: bool,
    /// Preserve cantillation marks (te'amim/waqf/svara).
    #[arg(long)]
    cantillation: bool,
}

#[derive(Debug, Args)]
struct LanguagesArgs {
    /// Optional filter substring matching code or language name.
    #[arg(long)]
    filter: Option<String>,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    for_machine: bool,
}

#[derive(Debug, Args)]
struct CatalogArgs {
    /// Export format: csv, bibtex, xml, or epub.
    #[arg(long, default_value = "csv")]
    format: String,
    /// Output file path (writes to stdout for text formats if omitted).
    #[arg(long, short = 'o')]
    output: Option<PathBuf>,
    /// Title used for EPUB catalog export.
    #[arg(long, default_value = "Calibre Library Catalog")]
    title: String,
}

#[derive(Debug, Args)]
struct SavedSearchesArgs {
    /// Save or update a search name.
    #[arg(long)]
    save: Option<String>,
    /// Query string paired with --save.
    #[arg(long)]
    query: Option<String>,
    /// Delete a saved search by name.
    #[arg(long)]
    delete: Option<String>,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    for_machine: bool,
}

#[derive(Debug, Args)]
struct TweakEpubArgs {
    /// Book ID with an EPUB format.
    book_id: i64,
    /// List entries inside the EPUB archive.
    #[arg(long)]
    list: bool,
    /// Run manifest/spine/XHTML/link checks.
    #[arg(long)]
    check: bool,
    /// Read a specific archive entry to stdout.
    #[arg(long)]
    read: Option<String>,
    /// Apply smart punctuation to a specific XHTML entry and write back.
    #[arg(long)]
    smarten: Option<String>,
}

#[derive(Debug, Args)]
struct ListArgs {
    /// Comma-separated list of fields to display (or "all").
    #[arg(short = 'f', long, default_value = "title,authors")]
    fields: String,
    /// Comma-separated list of fields to sort by.
    #[arg(long = "sort-by")]
    sort_by: Option<String>,
    /// Sort results in ascending order.
    #[arg(long)]
    ascending: bool,
    /// Filter results by search query.
    #[arg(short = 's', long)]
    search: Option<String>,
    /// Maximum line width for human-readable output (ignored with --for-machine).
    #[arg(short = 'w', long = "line-width", default_value_t = 0)]
    line_width: usize,
    /// Field separator for human-readable output.
    #[arg(long, default_value = " ")]
    separator: String,
    /// Prefix replacing the library root in format and cover paths.
    #[arg(long)]
    prefix: Option<String>,
    /// Maximum number of results to display (-1 for all).
    #[arg(long, default_value_t = -1, allow_hyphen_values = true)]
    limit: i64,
    /// Generate JSON output suitable for machine parsing.
    #[arg(long = "for-machine")]
    for_machine: bool,
    /// Accepted for calibredb flag parity.
    #[arg(long)]
    template: Option<String>,
    /// Accepted for calibredb flag parity.
    #[arg(long = "template-file")]
    template_file: Option<PathBuf>,
    /// Accepted for calibredb flag parity.
    #[arg(long = "template-title")]
    template_title: Option<String>,
}

#[derive(Debug, Args)]
struct SearchArgs {
    /// Maximum number of results to return (-1 for all).
    #[arg(short = 'l', long, default_value_t = -1, allow_hyphen_values = true)]
    limit: i64,
    /// Search expression tokens (joined with spaces).
    expression: Vec<String>,
}

#[derive(Debug, Args)]
struct AddArgs {
    /// Add even if a similar book already exists.
    #[arg(short = 'd', long)]
    duplicates: bool,
    /// Duplicate handling strategy (ignore|overwrite|new_record).
    #[arg(short = 'm', long)]
    automerge: Option<String>,
    /// Add an empty book with no format files.
    #[arg(short = 'e', long)]
    empty: bool,
    /// Set the title of the added book.
    #[arg(short = 't', long)]
    title: Option<String>,
    /// Set authors separated by '&'.
    #[arg(short = 'a', long)]
    authors: Option<String>,
    /// Set the ISBN identifier.
    #[arg(short = 'i', long)]
    isbn: Option<String>,
    /// Set an identifier (key:value); may be specified multiple times.
    #[arg(short = 'I', long = "identifier")]
    identifiers: Vec<String>,
    /// Set comma-separated tags.
    #[arg(short = 'T', long)]
    tags: Option<String>,
    /// Set the series name.
    #[arg(short = 's', long)]
    series: Option<String>,
    /// Set the series index.
    #[arg(short = 'S', long = "series-index")]
    series_index: Option<f64>,
    /// Set the publisher name.
    #[arg(short = 'p', long)]
    publisher: Option<String>,
    /// Set book comments/description.
    #[arg(long)]
    comments: Option<String>,
    /// Format files to attach to the new book.
    files: Vec<PathBuf>,
}

#[derive(Debug, Args)]
struct RemoveArgs {
    /// Permanently delete book files from disk (accepted for parity; deletes files).
    #[arg(long)]
    permanent: bool,
    /// Comma-separated book IDs or half-open ranges (e.g. 1,3,5-8).
    ids: String,
}

#[derive(Debug, Args)]
struct ExportArgs {
    /// Export all books in the database, ignoring positional IDs.
    #[arg(long)]
    all: bool,
    /// Output directory for exported files.
    #[arg(long = "to-dir", default_value = ".")]
    to_dir: PathBuf,
    /// Export all books directly into a single flat directory.
    #[arg(long = "single-dir")]
    single_dir: bool,
    /// Report progress to stderr.
    #[arg(long)]
    progress: bool,
    /// Keep non-ASCII characters in exported filenames.
    #[arg(long = "dont-asciiize")]
    dont_asciiize: bool,
    /// Do not rewrite embedded format metadata (default in Genesis).
    #[arg(long = "dont-update-metadata")]
    dont_update_metadata: bool,
    /// Do not write a sidecar metadata.opf file.
    #[arg(long = "dont-write-opf")]
    dont_write_opf: bool,
    /// Do not save cover image (accepted for flag parity).
    #[arg(long = "dont-save-cover")]
    dont_save_cover: bool,
    /// Do not save extra data files (accepted for flag parity).
    #[arg(long = "dont-save-extra-files")]
    dont_save_extra_files: bool,
    /// Optional comma-separated format filter (e.g. epub,pdf).
    #[arg(long)]
    formats: Option<String>,
    /// Comma-separated book IDs or ranges (required unless --all is passed).
    ids: Option<String>,
}

#[derive(Debug, Args)]
struct SetMetadataArgs {
    /// Field update formatted as field_name:value (repeatable).
    #[arg(short = 'f', long = "field")]
    fields: Vec<String>,
    /// List supported field names and exit.
    #[arg(short = 'l', long = "list-fields")]
    list_fields: bool,
    /// Book ID to update.
    book_id: Option<i64>,
    /// Optional path to a metadata.opf file (accepted for parity).
    opf_path: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct CheckLibraryArgs {
    /// Output report rows in CSV format.
    #[arg(short = 'c', long)]
    csv: bool,
    /// Comma-separated report names (default: all).
    #[arg(short = 'r', long, default_value = "all")]
    report: String,
    /// Comma-separated extensions to ignore.
    #[arg(short = 'e', long = "ignore_extensions")]
    ignore_extensions: Option<String>,
    /// Comma-separated filenames to ignore.
    #[arg(short = 'n', long = "ignore_names")]
    ignore_names: Option<String>,
    /// Accepted for calibredb flag parity.
    #[arg(long = "vacuum-fts-db")]
    vacuum_fts_db: bool,
    /// Emit structured JSON IntegrityReport.
    #[arg(long = "for-machine")]
    for_machine: bool,
}

#[derive(Debug, Args)]
struct ResearchArgs {
    /// Book ID to research.
    book_id: i64,
    /// Apply researched fields to the Calibre database.
    #[arg(long)]
    apply: bool,
    /// Overwrite existing non-empty metadata fields when applying.
    #[arg(long)]
    overwrite: bool,
    /// Ollama model tag (defaults to uncensored Qwen4 35B-A3B).
    #[arg(long, default_value = QWEN4_UNCENSORED_OLLAMA_TAG)]
    model: String,
    /// Ollama base URL.
    #[arg(long = "ollama-url", default_value = DEFAULT_OLLAMA_URL, env = "OLLAMA_URL")]
    ollama_url: String,
    /// Embed applied metadata into the book's EPUB file.
    #[arg(long)]
    polish: bool,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    for_machine: bool,
}

#[derive(Debug, Args)]
struct GenerateCoverArgs {
    /// Book ID to generate a cover for.
    book_id: i64,
    /// Editorial style preset (classic_editorial, painted_illustration, minimalist_swiss, vintage_woodcut, epic_fantasy_sci_fi, art_deco).
    #[arg(long, default_value = "classic_editorial")]
    style: String,
    /// Cover backend (auto, diffusion, llm-svg, procedural).
    #[arg(long, default_value = "auto")]
    backend: String,
    /// Number of candidates to generate (1-4).
    #[arg(long, default_value_t = 1)]
    count: u8,
    /// Optional deterministic seed.
    #[arg(long)]
    seed: Option<u64>,
    /// Optional local diffusion endpoint URL.
    #[arg(long = "endpoint-url")]
    endpoint_url: Option<String>,
    /// Optional Ollama/diffusion model identifier.
    #[arg(long)]
    model: Option<String>,
    /// Optional directory to write generated candidate files into.
    #[arg(long = "out-dir")]
    out_dir: Option<PathBuf>,
    /// Apply the first generated cover to the book library folder (cover.jpg + cover_alt_text.txt).
    #[arg(long)]
    apply: bool,
    /// Embed the applied cover into the book's EPUB file.
    #[arg(long)]
    polish: bool,
    /// Emit structured JSON output.
    #[arg(long = "for-machine")]
    for_machine: bool,
}

fn plain_output_enabled(flag: bool) -> bool {
    flag || std::env::var_os("NO_COLOR").is_some()
}

fn extract_year_from_pubdate(raw: &str) -> Option<i32> {
    let mut digits = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
            if digits.len() == 4 {
                if let Ok(year) = digits.parse::<i32>()
                    && (1000..=2100).contains(&year)
                {
                    return Some(year);
                }
                digits.remove(0);
            }
        } else {
            digits.clear();
        }
    }
    None
}

fn build_snapshot(book: &BookRecord, include_excerpt: bool) -> BookMetadataSnapshot {
    let pub_year = book.pubdate.as_deref().and_then(extract_year_from_pubdate);
    let isbn = book
        .identifiers
        .get("isbn")
        .or_else(|| book.identifiers.get("ISBN"))
        .cloned()
        .filter(|s| !s.trim().is_empty());
    let language = book
        .languages
        .first()
        .cloned()
        .filter(|s| !s.trim().is_empty());
    let excerpt = if include_excerpt {
        let readable = ["EPUB", "HTML", "HTM", "XHTML", "TXT", "MD", "FB2"];
        readable.iter().find_map(|pref| {
            let fmt = book
                .formats
                .iter()
                .find(|f| f.format.eq_ignore_ascii_case(pref))?;
            let doc = parse_file(&fmt.path, None).ok()?;
            let mut text = String::new();
            for ch in doc.chapters {
                let t = ch.text.trim();
                if !t.is_empty() {
                    if !text.is_empty() {
                        text.push_str("\n\n");
                    }
                    text.push_str(t);
                    if text.chars().count() >= MAX_EXCERPT_CHARS {
                        break;
                    }
                }
            }
            let out: String = text.chars().take(MAX_EXCERPT_CHARS).collect();
            if out.trim().is_empty() {
                None
            } else {
                Some(out)
            }
        })
    } else {
        None
    };

    BookMetadataSnapshot {
        id: book.id,
        title: book.title.clone(),
        authors: book.authors.clone(),
        series: book.series.clone(),
        series_index: if book.series.is_some() {
            Some(book.series_index as f32)
        } else {
            None
        },
        publisher: book.publisher.clone(),
        pub_year,
        isbn,
        language,
        synopsis: book.comments.clone(),
        tags: book.tags.clone(),
        has_cover: book.has_cover,
        excerpt,
    }
}

async fn polish_epub_for_book(
    lib: &Library,
    book: &BookRecord,
    meta: &EpubMetadataUpdate,
    cover_jpeg: Option<&[u8]>,
) -> Result<bool> {
    let Some(epub_fmt) = book
        .formats
        .iter()
        .find(|f| f.format.eq_ignore_ascii_case("EPUB"))
    else {
        return Ok(false);
    };
    let bytes = fs::read(&epub_fmt.path)
        .with_context(|| format!("failed to read EPUB at {}", epub_fmt.path.display()))?;
    let polished = polish_epub_bytes(&bytes, meta, cover_jpeg)
        .map_err(|e| anyhow::anyhow!("EPUB polish failed: {e}"))?;
    lib.attach_format_bytes(book.id, "EPUB", &polished, true)
        .await?;
    Ok(true)
}

async fn cmd_research(lib_path: &Path, args: ResearchArgs, plain: bool) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let book = lib.get_book(args.book_id).await?;
    let snapshot = build_snapshot(&book, true);
    let gaps = detect_metadata_gaps(&snapshot);

    let client = OllamaClient::new(&args.ollama_url, std::time::Duration::from_secs(120))
        .map_err(|e| anyhow::anyhow!("failed to build Ollama client: {e}"))?;
    let mut researcher = OllamaBookResearcher::new(client).with_model(&args.model);
    if let Ok(ol) = OpenLibraryLookup::default_client() {
        researcher = researcher.with_lookup(std::sync::Arc::new(ol));
    }

    let research = researcher
        .research(&snapshot, None)
        .await
        .map_err(|e| anyhow::anyhow!("book research failed (is Ollama running at {}?): {e}", args.ollama_url))?;

    let mut applied_fields: Vec<String> = Vec::new();
    let mut polished = false;
    if args.apply {
        let mut sel = ResearchApplySelection::for_gaps(&gaps);
        if args.overwrite {
            sel.title = research.title.is_some();
            sel.authors = !research.authors.is_empty();
            sel.series = research.series.is_some();
            sel.publisher = research.publisher.is_some();
            sel.isbn = !research.isbn_candidates.is_empty();
            sel.language = research.language.is_some();
            sel.synopsis = research.synopsis.is_some();
            sel.tags = !research.tags.is_empty();
            sel.overwrite_existing = true;
        }
        let mut update = MetadataUpdate::default();
        let mut epub_meta = EpubMetadataUpdate::default();
        if sel.title
            && let Some(ref v) = research.title
            && (sel.overwrite_existing || book.title.trim().is_empty())
        {
            update.title = Some(v.clone());
            epub_meta.title = Some(v.clone());
            applied_fields.push("title".to_string());
        }
        if sel.authors
            && !research.authors.is_empty()
            && (sel.overwrite_existing || book.authors.is_empty())
        {
            update.authors = Some(research.authors.clone());
            epub_meta.authors = Some(research.authors.clone());
            applied_fields.push("authors".to_string());
        }
        if sel.series
            && let Some(ref v) = research.series
            && (sel.overwrite_existing || book.series.as_deref().is_none_or(|s| s.trim().is_empty()))
        {
            update.series = Some(Some(v.clone()));
            if let Some(idx) = research.series_index {
                update.series_index = Some(idx as f64);
            }
            applied_fields.push("series".to_string());
        }
        if sel.publisher
            && let Some(ref v) = research.publisher
            && (sel.overwrite_existing || book.publisher.as_deref().is_none_or(|s| s.trim().is_empty()))
        {
            update.publisher = Some(Some(v.clone()));
            epub_meta.publisher = Some(v.clone());
            applied_fields.push("publisher".to_string());
        }
        if sel.isbn
            && let Some(v) = research.isbn_candidates.first()
            && (sel.overwrite_existing || !book.identifiers.contains_key("isbn"))
        {
            let mut ids = book.identifiers.clone();
            ids.insert("isbn".to_string(), v.clone());
            update.identifiers = Some(ids);
            epub_meta.identifier = Some(format!("urn:isbn:{v}"));
            applied_fields.push("isbn".to_string());
        }
        if sel.language
            && let Some(ref v) = research.language
            && (sel.overwrite_existing || book.languages.is_empty())
        {
            update.languages = Some(vec![v.clone()]);
            epub_meta.language = Some(v.clone());
            applied_fields.push("language".to_string());
        }
        if sel.synopsis
            && let Some(ref v) = research.synopsis
            && (sel.overwrite_existing
                || book.comments.as_deref().map(|s| s.trim().chars().count()).unwrap_or(0) < 20)
        {
            update.comments = Some(Some(v.clone()));
            epub_meta.description = Some(v.clone());
            applied_fields.push("synopsis".to_string());
        }
        if sel.tags
            && !research.tags.is_empty()
            && (sel.overwrite_existing || book.tags.is_empty())
        {
            update.tags = Some(research.tags.clone());
            epub_meta.subjects = Some(research.tags.clone());
            applied_fields.push("tags".to_string());
        }

        if !applied_fields.is_empty() {
            let updated = lib.set_metadata(book.id, update).await?;
            let _ = lib.write_metadata_opf(book.id).await?;
            if args.polish {
                polished = polish_epub_for_book(&lib, &updated, &epub_meta, None).await?;
            }
        }
    }

    if args.for_machine {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "book_id": book.id,
                "gaps": gaps,
                "research": research,
                "applied_fields": applied_fields,
                "polished_epub": polished,
            }))?
        );
    } else if plain {
        println!("Book {}: {}", book.id, book.title);
        println!("Model: {}", research.model_used);
        println!("Gaps: {}", gaps.summary);
        if let Some(ref s) = research.synopsis {
            println!("Synopsis: {s}");
        }
        if !research.tags.is_empty() {
            println!("Tags: {}", research.tags.join(", "));
        }
        if let Some(ref s) = research.series {
            println!("Series: {s}");
        }
        if let Some(ref p) = research.publisher {
            println!("Publisher: {p}");
        }
        if let Some(y) = research.pub_year {
            println!("Year: {y}");
        }
        if !applied_fields.is_empty() {
            println!("Applied fields: {}", applied_fields.join(", "));
        }
        if polished {
            println!("EPUB polished: yes");
        }
    } else {
        println!("Research for book {} ({})", book.id, book.title);
        println!("  model: {}", research.model_used);
        println!("  gaps:  {}", gaps.summary);
        if let Some(ref s) = research.synopsis {
            println!("  synopsis: {s}");
        }
        if !research.tags.is_empty() {
            println!("  tags: {}", research.tags.join(", "));
        }
        if !applied_fields.is_empty() {
            println!("  applied: {}", applied_fields.join(", "));
        }
        if polished {
            println!("  polished EPUB: true");
        }
    }
    Ok(())
}

async fn cmd_generate_cover(lib_path: &Path, args: GenerateCoverArgs, plain: bool) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let book = lib.get_book(args.book_id).await?;
    let style: CoverStylePreset = args
        .style
        .parse()
        .map_err(|e: String| anyhow::anyhow!(e))?;
    let backend: CoverGenBackendChoice = args
        .backend
        .parse()
        .map_err(|e: String| anyhow::anyhow!(e))?;

    let req = CoverGenRequest {
        title: book.title.clone(),
        author: book
            .authors
            .first()
            .cloned()
            .unwrap_or_else(|| "Unknown".to_string()),
        series: book.series.clone(),
        brief: CoverArtBrief::default(),
        style,
        count: args.count.clamp(1, 4),
        seed: args.seed,
        config: CoverGenConfig {
            backend,
            endpoint_url: args.endpoint_url,
            model_id: args.model,
            overlay_typography: true,
            ..Default::default()
        },
    };

    let studio = match backend {
        CoverGenBackendChoice::Procedural => AiCoverStudio::procedural_only(),
        _ => OllamaClient::new(DEFAULT_OLLAMA_URL, std::time::Duration::from_secs(120))
            .and_then(AiCoverStudio::default_with_ollama)
            .unwrap_or_else(|_| AiCoverStudio::procedural_only()),
    };

    let candidates = studio
        .generate_covers(&req)
        .await
        .map_err(|e| anyhow::anyhow!("cover generation failed: {e}"))?;

    if let Some(ref out_dir) = args.out_dir {
        fs::create_dir_all(out_dir)?;
        for cand in &candidates {
            if let Some(ref b64) = cand.image_bytes_base64 {
                let bytes = BASE64_STD.decode(b64)?;
                fs::write(out_dir.join(format!("{}.jpg", cand.candidate_id)), bytes)?;
            }
            if let Some(ref svg) = cand.svg_source {
                fs::write(out_dir.join(format!("{}.svg", cand.candidate_id)), svg)?;
            }
            fs::write(
                out_dir.join(format!("{}.alt.txt", cand.candidate_id)),
                &cand.alt_text,
            )?;
        }
    }

    let mut applied = false;
    let mut polished = false;
    if args.apply
        && let Some(first) = candidates.first()
        && let Some(ref b64) = first.image_bytes_base64
    {
        let bytes = BASE64_STD.decode(b64)?;
        lib.set_cover_bytes(book.id, &bytes).await?;
        let book_dir = lib.root().join(&book.path);
        fs::create_dir_all(&book_dir)?;
        fs::write(book_dir.join("cover_alt_text.txt"), first.alt_text.trim())?;
        applied = true;
        if args.polish {
            polished =
                polish_epub_for_book(&lib, &book, &EpubMetadataUpdate::default(), Some(&bytes))
                    .await?;
        }
    }

    if args.for_machine {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "book_id": book.id,
                "applied": applied,
                "polished_epub": polished,
                "candidates": candidates,
            }))?
        );
    } else if plain {
        println!("Book {}: {}", book.id, book.title);
        for (i, cand) in candidates.iter().enumerate() {
            println!(
                "Candidate {}: id={} backend={} style={} size={}x{}",
                i + 1,
                cand.candidate_id,
                cand.backend_used,
                cand.style,
                cand.width,
                cand.height
            );
            println!("Alt text: {}", cand.alt_text);
        }
        if applied {
            println!("Cover applied: yes");
        }
        if polished {
            println!("EPUB polished: yes");
        }
    } else {
        println!(
            "Generated {} cover candidate(s) for book {} ({}):",
            candidates.len(),
            book.id,
            book.title
        );
        for cand in &candidates {
            println!(
                "  {} [{} / {} {}x{}] - {}",
                cand.candidate_id,
                cand.backend_used,
                cand.style,
                cand.width,
                cand.height,
                cand.alt_text
            );
        }
        if applied {
            println!("  applied cover.jpg and cover_alt_text.txt");
        }
        if polished {
            println!("  polished EPUB: true");
        }
    }
    Ok(())
}

fn require_library_path(opt: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = opt {
        return Ok(p);
    }
    if let Some(legacy) = std::env::var_os("CALIBRE_LIBRARY_PATH").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(legacy));
    }
    let cwd = PathBuf::from(".");
    if cwd.join("metadata.db").is_file() {
        return Ok(cwd);
    }
    bail!(
        "No library path specified; pass --with-library <path> or set GENESIS_LIBRARY_PATH (legacy: CALIBRE_LIBRARY_PATH)"
    )
}

fn normalize_field(field: &str) -> String {
    match field.trim() {
        "sort" => "title_sort".to_string(),
        other => other.to_string(),
    }
}

fn resolve_fields(spec: &str) -> Result<Vec<String>> {
    let raw = split_csv(spec);
    if raw.iter().any(|f| f == "all") {
        return Ok(ALL_FIELDS.iter().map(|s| (*s).to_string()).collect());
    }
    let mut out = Vec::new();
    for item in raw {
        let norm = normalize_field(&item);
        if norm != "id" && !ALL_FIELDS.contains(&norm.as_str()) {
            bail!("Unknown fields: {item}");
        }
        if !out.contains(&norm) {
            out.push(norm);
        }
    }
    Ok(out)
}

fn cmp_books_by_field(a: &BookRecord, b: &BookRecord, field: &str) -> Ordering {
    match field {
        "id" => a.id.cmp(&b.id),
        "title" => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
        "title_sort" | "sort" => a
            .sort
            .as_deref()
            .unwrap_or(&a.title)
            .to_lowercase()
            .cmp(&b.sort.as_deref().unwrap_or(&b.title).to_lowercase()),
        "authors" => a.authors.join(" & ").cmp(&b.authors.join(" & ")),
        "author_sort" => a
            .author_sort
            .as_deref()
            .unwrap_or("")
            .cmp(b.author_sort.as_deref().unwrap_or("")),
        "publisher" => a
            .publisher
            .as_deref()
            .unwrap_or("")
            .cmp(b.publisher.as_deref().unwrap_or("")),
        "series" => a
            .series
            .as_deref()
            .unwrap_or("")
            .cmp(b.series.as_deref().unwrap_or("")),
        "series_index" => a
            .series_index
            .partial_cmp(&b.series_index)
            .unwrap_or(Ordering::Equal),
        "size" => {
            let sa: i64 = a.formats.iter().map(|f| f.uncompressed_size).sum();
            let sb: i64 = b.formats.iter().map(|f| f.uncompressed_size).sum();
            sa.cmp(&sb)
        }
        "timestamp" => a
            .timestamp
            .as_deref()
            .unwrap_or("")
            .cmp(b.timestamp.as_deref().unwrap_or("")),
        "pubdate" => a
            .pubdate
            .as_deref()
            .unwrap_or("")
            .cmp(b.pubdate.as_deref().unwrap_or("")),
        "last_modified" => a.last_modified.cmp(&b.last_modified),
        "uuid" => a
            .uuid
            .as_deref()
            .unwrap_or("")
            .cmp(b.uuid.as_deref().unwrap_or("")),
        _ => a.id.cmp(&b.id),
    }
}

fn format_path_with_prefix(path: &Path, lib_root: &Path, prefix: Option<&str>) -> String {
    let normalized = path.to_string_lossy().replace('\\', "/");
    if let Some(pref) = prefix {
        let root_str = lib_root.to_string_lossy().replace('\\', "/");
        if normalized == root_str {
            return pref.to_string();
        }
        if let Some(rest) = normalized.strip_prefix(&format!("{root_str}/")) {
            return format!("{}/{rest}", pref.trim_end_matches('/'));
        }
    }
    normalized
}

fn book_field_json(
    book: &BookRecord,
    field: &str,
    lib_root: &Path,
    prefix: Option<&str>,
) -> Option<Value> {
    match field {
        "title" => Some(json!(book.title)),
        "title_sort" | "sort" => book.sort.as_ref().map(|v| json!(v)),
        "authors" => Some(json!(book.authors.join(" & "))),
        "author_sort" => book.author_sort.as_ref().map(|v| json!(v)),
        "tags" => Some(json!(book.tags)),
        "series" => book.series.as_ref().map(|v| json!(v)),
        "series_index" => Some(json!(book.series_index)),
        "publisher" => book.publisher.as_ref().map(|v| json!(v)),
        "comments" => book.comments.as_ref().map(|v| json!(v)),
        "identifiers" => Some(json!(book.identifiers)),
        "isbn" => Some(json!(
            book.identifiers
                .get("isbn")
                .map(String::as_str)
                .unwrap_or("")
        )),
        "formats" => {
            let paths: Vec<String> = book
                .formats
                .iter()
                .map(|f| format_path_with_prefix(&f.path, lib_root, prefix))
                .collect();
            Some(json!(paths))
        }
        "size" => {
            let total: i64 = book.formats.iter().map(|f| f.uncompressed_size).sum();
            Some(json!(total))
        }
        "timestamp" => book.timestamp.as_ref().map(|v| json!(v)),
        "pubdate" => book.pubdate.as_ref().map(|v| json!(v)),
        "last_modified" => Some(json!(book.last_modified)),
        "uuid" => book.uuid.as_ref().map(|v| json!(v)),
        "cover" => {
            if book.has_cover {
                let p = lib_root.join(&book.path).join("cover.jpg");
                Some(json!(format_path_with_prefix(&p, lib_root, prefix)))
            } else {
                None
            }
        }
        "languages" => Some(json!([])),
        "rating" => None,
        _ => None,
    }
}

fn format_value_human(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.replace('\n', " "),
        Value::Array(items) => {
            let joined = items
                .iter()
                .map(format_value_human)
                .collect::<Vec<_>>()
                .join(", ");
            format!("[{joined}]")
        }
        Value::Object(map) => map
            .iter()
            .map(|(k, val)| format!("{k}:{}", format_value_human(val)))
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

async fn cmd_list(lib_path: &Path, args: ListArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let fields = resolve_fields(&args.fields)?;
    let ascending = if args.sort_by.is_none() {
        true
    } else {
        args.ascending
    };
    let sort_fields: Vec<String> = match args.sort_by.as_deref() {
        Some(s) => split_csv(s).into_iter().map(|f| normalize_field(&f)).collect(),
        None => vec!["id".to_string()],
    };

    let mut books = match args.search.as_deref() {
        Some(q) if !q.trim().is_empty() => lib.search(q).await?,
        _ => lib.list_books().await?,
    };

    books.sort_by(|a, b| {
        for sf in &sort_fields {
            let ord = cmp_books_by_field(a, b, sf);
            if ord != Ordering::Equal {
                return if ascending { ord } else { ord.reverse() };
            }
        }
        Ordering::Equal
    });

    if args.limit >= 0 {
        books.truncate(args.limit as usize);
    }

    if args.for_machine {
        let mut records = Vec::with_capacity(books.len());
        for book in &books {
            let mut obj = Map::new();
            obj.insert("id".to_string(), json!(book.id));
            for f in &fields {
                if f == "id" {
                    continue;
                }
                if let Some(val) = book_field_json(book, f, lib.root(), args.prefix.as_deref()) {
                    obj.insert(f.clone(), val);
                }
            }
            records.push(Value::Object(obj));
        }
        println!("{}", serde_json::to_string_pretty(&records)?);
        return Ok(());
    }

    let mut display_cols = vec!["id".to_string()];
    for f in &fields {
        if f != "id" {
            display_cols.push(f.clone());
        }
    }
    println!("{}", display_cols.join(&args.separator));
    for book in &books {
        let mut row = Vec::with_capacity(display_cols.len());
        for col in &display_cols {
            if col == "id" {
                row.push(book.id.to_string());
            } else {
                let s = book_field_json(book, col, lib.root(), args.prefix.as_deref())
                    .map(|v| format_value_human(&v))
                    .unwrap_or_default();
                row.push(s);
            }
        }
        let line = row.join(&args.separator);
        if args.line_width > 0 && line.chars().count() > args.line_width {
            let truncated: String = line.chars().take(args.line_width).collect();
            println!("{truncated}");
        } else {
            println!("{line}");
        }
    }
    Ok(())
}

async fn cmd_search(lib_path: &Path, args: SearchArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let query = args.expression.join(" ");
    let mut books = if query.trim().is_empty() {
        lib.list_books().await?
    } else {
        lib.search(&query).await?
    };
    if args.limit >= 0 {
        books.truncate(args.limit as usize);
    }
    let ids: Vec<String> = books.iter().map(|b| b.id.to_string()).collect();
    if !ids.is_empty() {
        println!("{}", ids.join(","));
    }
    Ok(())
}

async fn cmd_add(lib_path: &Path, args: AddArgs) -> Result<()> {
    let lib = if lib_path.join("metadata.db").is_file() {
        Library::open(lib_path).await?
    } else {
        Library::create(lib_path).await?
    };

    if !args.empty && args.files.is_empty() {
        bail!("No files specified; pass file paths or --empty");
    }

    let mut identifiers = BTreeMap::new();
    if let Some(isbn) = args.isbn.as_deref()
        && !isbn.trim().is_empty() {
            identifiers.insert("isbn".to_string(), isbn.trim().to_string());
        }
    for spec in &args.identifiers {
        let (k, v) = parse_identifier(spec)?;
        if !v.is_empty() {
            identifiers.insert(k, v);
        }
    }

    let title = args.title.clone().unwrap_or_else(|| {
        args.files
            .first()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Unknown".to_string())
    });

    let mut new_book = NewBook::new(title);
    if let Some(authors_raw) = args.authors.as_deref() {
        new_book.authors = split_authors(authors_raw);
    }
    if let Some(tags_raw) = args.tags.as_deref() {
        new_book.tags = split_csv(tags_raw);
    }
    new_book.series = args.series;
    new_book.series_index = args.series_index;
    new_book.publisher = args.publisher;
    new_book.comments = args.comments;
    new_book.identifiers = identifiers;

    let automerge = args.automerge.as_deref().map(str::to_ascii_lowercase);
    if !args.duplicates && automerge.as_deref() != Some("new_record") {
        let existing = lib.list_books().await?;
        let target_title = new_book.title.to_lowercase();
        let target_authors: Vec<String> = new_book
            .authors
            .iter()
            .map(|a| a.to_lowercase())
            .collect();
        if let Some(dup) = existing.iter().find(|b| {
            b.title.to_lowercase() == target_title
                && (target_authors.is_empty()
                    || b.authors
                        .iter()
                        .map(|a| a.to_lowercase())
                        .collect::<Vec<_>>()
                        == target_authors)
        }) {
            match automerge.as_deref() {
                Some("ignore") => {
                    for f in &args.files {
                        let _ = lib.attach_format(dup.id, f, None, false).await;
                    }
                    println!("Merged book ids: {}", dup.id);
                    return Ok(());
                }
                Some("overwrite") => {
                    for f in &args.files {
                        lib.attach_format(dup.id, f, None, true).await?;
                    }
                    println!("Merged book ids: {}", dup.id);
                    return Ok(());
                }
                _ => {
                    // Match calibredb behavior of reporting duplicate skipped.
                    println!("The following books were not added as they already exist in the database:");
                    println!("  {}", dup.title);
                    return Ok(());
                }
            }
        }
    }

    if !args.empty {
        new_book.format_files = args.files;
    }

    let created = lib.add_book(new_book).await?;
    println!("Added book ids: {}", created.id);
    Ok(())
}

async fn cmd_remove(lib_path: &Path, args: RemoveArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let ids = parse_id_list(&args.ids)?;
    if ids.is_empty() {
        bail!("No valid book IDs specified");
    }
    let _ = args.permanent;
    for id in ids {
        lib.remove_book(id, true)
            .await
            .with_context(|| format!("failed to remove book {id}"))?;
    }
    Ok(())
}

async fn cmd_export(lib_path: &Path, args: ExportArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let books = if args.all {
        lib.list_books().await?
    } else {
        let Some(spec) = args.ids.as_deref() else {
            bail!("Specify book IDs or pass --all");
        };
        let ids = parse_id_list(spec)?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(lib.get_book(id).await?);
        }
        out
    };

    let format_filter: Option<BTreeSet<String>> = args.formats.as_deref().map(|s| {
        split_csv(s)
            .into_iter()
            .map(|f| f.to_ascii_uppercase())
            .collect()
    });

    fs::create_dir_all(&args.to_dir)?;
    for book in &books {
        let author = book
            .authors
            .first()
            .map(String::as_str)
            .unwrap_or("Unknown");
        let base_dir = if args.single_dir {
            args.to_dir.clone()
        } else {
            let author_seg = if args.dont_asciiize {
                author.to_string()
            } else {
                sanitize_filename(author)
            };
            let title_seg = if args.dont_asciiize {
                book.title.clone()
            } else {
                sanitize_filename(&book.title)
            };
            args.to_dir.join(author_seg).join(title_seg)
        };
        fs::create_dir_all(&base_dir)?;

        let stem = if args.dont_asciiize {
            format!("{} - {}", book.title, author)
        } else {
            sanitize_filename(&format!("{} - {}", book.title, author))
        };

        for fmt in &book.formats {
            if let Some(ref filter) = format_filter
                && !filter.contains(&fmt.format.to_ascii_uppercase()) {
                    continue;
                }
            let ext = fmt.format.to_ascii_lowercase();
            let dest = base_dir.join(format!("{stem}.{ext}"));
            lib.export_format(book.id, &fmt.format, &dest).await?;
            if args.progress {
                eprintln!("Exported book {} ({}) -> {}", book.id, fmt.format, dest.display());
            }
        }

        if !args.dont_write_opf {
            let opf = render_metadata_opf(book);
            let opf_path = if args.single_dir {
                base_dir.join(format!("{stem}.opf"))
            } else {
                base_dir.join("metadata.opf")
            };
            fs::write(&opf_path, opf)?;
        }
    }
    Ok(())
}

async fn cmd_set_metadata(lib_path: &Path, args: SetMetadataArgs) -> Result<()> {
    if args.list_fields {
        for f in SETTABLE_FIELDS {
            println!("{f}");
        }
        return Ok(());
    }
    let Some(book_id) = args.book_id else {
        bail!("book_id is required unless --list-fields is passed");
    };
    if args.fields.is_empty() && args.opf_path.is_none() {
        bail!("Specify at least one --field name:value");
    }

    let lib = Library::open(lib_path).await?;
    let mut update = MetadataUpdate::default();
    let mut identifiers_patch: Option<BTreeMap<String, String>> = None;

    for raw in &args.fields {
        let Some((name, value)) = raw.split_once(':') else {
            bail!("invalid --field '{raw}'; expected 'field_name:value'");
        };
        let key = name.trim().to_ascii_lowercase();
        let val = value.trim();
        match key.as_str() {
            "title" => update.title = Some(val.to_string()),
            "authors" => update.authors = Some(split_authors(val)),
            "tags" => update.tags = Some(split_csv(val)),
            "series" => {
                update.series = if val.is_empty() {
                    Some(None)
                } else {
                    Some(Some(val.to_string()))
                }
            }
            "series_index" => {
                let idx: f64 = val
                    .parse()
                    .with_context(|| format!("invalid series_index '{val}'"))?;
                update.series_index = Some(idx);
            }
            "publisher" => {
                update.publisher = if val.is_empty() {
                    Some(None)
                } else {
                    Some(Some(val.to_string()))
                }
            }
            "comments" => {
                update.comments = if val.is_empty() {
                    Some(None)
                } else {
                    Some(Some(val.to_string()))
                }
            }
            "isbn" => {
                let map = identifiers_patch.get_or_insert_with(BTreeMap::new);
                if val.is_empty() {
                    map.remove("isbn");
                } else {
                    map.insert("isbn".to_string(), val.to_string());
                }
            }
            "identifiers" => {
                let parsed = parse_identifiers_csv(val)?;
                let map = identifiers_patch.get_or_insert_with(BTreeMap::new);
                for (k, v) in parsed {
                    map.insert(k, v);
                }
            }
            other => bail!("unsupported metadata field '{other}'"),
        }
    }

    if let Some(patch) = identifiers_patch {
        let mut merged = lib.get_book(book_id).await?.identifiers;
        for (k, v) in patch {
            merged.insert(k, v);
        }
        update.identifiers = Some(merged);
    }

    let updated = lib.set_metadata(book_id, update).await?;
    let _ = lib.write_metadata_opf(book_id).await?;
    println!("Updated book {} ({})", updated.id, updated.title);
    Ok(())
}

async fn cmd_check_library(lib_path: &Path, args: CheckLibraryArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let report = check_library(&lib).await?;

    if args.for_machine {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if args.csv {
        println!("check,detail");
        println!("pragma_integrity,{}", report.pragma_integrity);
        for (id, p) in &report.missing_book_dirs {
            println!("missing_book_dirs,{}:{}", id, p.display());
        }
        for (id, fmt, p) in &report.missing_format_files {
            println!("missing_format_files,{}:{}:{}", id, fmt, p.display());
        }
        for (id, fmt, expected, actual) in &report.size_mismatches {
            println!("size_mismatches,{id}:{fmt}:expected={expected}:actual={actual}");
        }
        for (id, p) in &report.missing_metadata_opf {
            println!("missing_metadata_opf,{}:{}", id, p.display());
        }
        for p in &report.extra_unindexed_files {
            println!("extra_unindexed_files,{}", p.display());
        }
        for p in &report.orphan_folders {
            println!("orphan_folders,{}", p.display());
        }
        for link in &report.orphan_links {
            println!("orphan_links,{link}");
        }
    } else if report.ok {
        println!("No errors found (pragma_integrity={})", report.pragma_integrity);
    } else {
        println!("Library integrity issues found (pragma_integrity={}):", report.pragma_integrity);
        for (id, p) in &report.missing_book_dirs {
            println!("  missing_book_dirs: book {id} -> {}", p.display());
        }
        for (id, fmt, p) in &report.missing_format_files {
            println!("  missing_format_files: book {id} ({fmt}) -> {}", p.display());
        }
        for (id, fmt, expected, actual) in &report.size_mismatches {
            println!(
                "  size_mismatches: book {id} ({fmt}) expected {expected} bytes, found {actual}"
            );
        }
        for (id, p) in &report.missing_metadata_opf {
            println!("  missing_metadata_opf: book {id} -> {}", p.display());
        }
        for p in &report.extra_unindexed_files {
            println!("  extra_unindexed_files: {}", p.display());
        }
        for p in &report.orphan_folders {
            println!("  orphan_folders: {}", p.display());
        }
        for link in &report.orphan_links {
            println!("  orphan_links: {link}");
        }
    }

    if !report.ok {
        bail!("library integrity check failed");
    }
    Ok(())
}

fn cmd_clone_voice(args: CloneVoiceArgs) -> Result<()> {
    let mut decoded = Vec::with_capacity(args.samples.len());
    for (idx, path) in args.samples.iter().enumerate() {
        let raw = fs::read(path)
            .with_context(|| format!("failed to read WAV sample {}", path.display()))?;
        let (pcm, sr) = decode_wav_mono(&raw).map_err(|e| anyhow::anyhow!(e))?;
        let transcript = args
            .transcripts
            .get(idx)
            .or_else(|| args.transcripts.first())
            .cloned();
        decoded.push(DecodedVoiceSample {
            label: path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("sample")
                .to_string(),
            samples: pcm,
            sample_rate: sr,
            transcript,
        });
    }
    let combined = combine_voice_samples(&decoded, DEFAULT_CLONE_SAMPLE_RATE, DEFAULT_CLONE_GAP_MS)
        .map_err(|e| anyhow::anyhow!(e))?;
    fs::create_dir_all(&args.out_dir)?;
    let wav_path = args.out_dir.join("composite.wav");
    fs::write(&wav_path, &combined.wav_bytes)?;
    let meta = json!({
        "name": args.name,
        "sample_count": combined.sample_count,
        "sample_rate": combined.sample_rate,
        "total_duration_secs": combined.total_duration_secs,
        "transcript": combined.transcript,
        "sha256": combined.sha256,
        "composite_path": wav_path,
        "supported_engines": ["omnivoice", "qwen3_tts_1_7b", "qwen3_tts_0_6b"],
    });
    fs::write(
        args.out_dir.join("voice.json"),
        serde_json::to_vec_pretty(&meta)?,
    )?;
    if args.for_machine {
        println!("{}", serde_json::to_string_pretty(&meta)?);
    } else {
        println!(
            "Cloned voice '{}' ({} samples, {:.2}s) -> {}",
            args.name,
            combined.sample_count,
            combined.total_duration_secs,
            wav_path.display()
        );
    }
    Ok(())
}

async fn cmd_media_sync(lib_path: &Path, args: MediaSyncArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let kind: MediaServerKind = args.kind.parse().map_err(|e: genesis_devices::MediaServerError| anyhow::anyhow!(e))?;
    if let Some(ref out_dir) = args.export_nfo_dir {
        let report = export_for_media_server(&lib, out_dir, kind)
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if args.url.trim().is_empty() {
        bail!("--url is required unless --export-nfo-dir is specified");
    }
    let sync_direction = match args.direction.trim().to_ascii_lowercase().as_str() {
        "pull_only" => SyncDirection::PullOnly,
        "push_only" => SyncDirection::PushOnly,
        _ => SyncDirection::TwoWay,
    };
    let cfg = MediaServerConfig {
        id: "cli".to_string(),
        name: kind.display_name().to_string(),
        kind,
        base_url: args.url,
        api_token: args.token,
        user_id: args.user_id,
        sync_direction,
        enabled: true,
    };
    let connector = build_connector(&cfg);
    let mut store = AnchorStore::open(&args.anchors)?;
    let engine = MediaSyncEngine::new(sync_direction);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let report = engine
        .sync_all_libraries(connector.as_ref(), &lib, &mut store, now_ms)
        .await
        .map_err(|e| anyhow::anyhow!(e))?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

async fn cmd_translate_book(lib_path: &Path, args: TranslateBookArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let book = lib.get_book(args.book_id).await?;
    let text = args
        .text
        .or_else(|| book.comments.clone())
        .unwrap_or_else(|| book.title.clone());
    let req = TranslationRequest {
        text,
        source_lang: book.languages.first().cloned(),
        target_lang: args.target_lang,
        include_furigana: args.furigana,
        include_vocalization: args.vocalization,
        preserve_cantillation: args.cantillation,
        preserve_tones: true,
        context: Some(format!("Book title: {}", book.title)),
    };
    let translator = GeminiTranslator::from_env()
        .map_err(|e| anyhow::anyhow!(e))?
        .with_model(args.model);
    let resp = translator.translate(&req).await.map_err(|e| anyhow::anyhow!(e))?;
    println!("{}", serde_json::to_string_pretty(&resp)?);
    Ok(())
}

fn cmd_languages(args: LanguagesArgs) -> Result<()> {
    let filter_lower = args.filter.as_deref().map(str::to_ascii_lowercase);
    let langs: Vec<_> = WORLD_LANGUAGES
        .iter()
        .filter(|l| {
            let Some(ref f) = filter_lower else {
                return true;
            };
            l.code.to_ascii_lowercase().contains(f)
                || l.english_name.to_ascii_lowercase().contains(f)
                || l.native_name.to_ascii_lowercase().contains(f)
        })
        .collect();
    if args.for_machine {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "total": WORLD_LANGUAGES.len(),
                "population_coverage_pct": global_population_coverage_pct(),
                "default_model": DEFAULT_GEMINI_MODEL,
                "languages": langs,
            }))?
        );
    } else {
        println!(
            "Supported world languages: {} ({:.2}% global population coverage, default translator: {})",
            WORLD_LANGUAGES.len(),
            global_population_coverage_pct(),
            DEFAULT_GEMINI_MODEL
        );
        for l in langs {
            println!("  {:<10} {:<24} ({})", l.code, l.english_name, l.native_name);
        }
    }
    Ok(())
}

async fn cmd_catalog(lib_path: &Path, args: CatalogArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let bytes = match args.format.trim().to_ascii_lowercase().as_str() {
        "csv" => export_catalog_csv(&lib).await?.into_bytes(),
        "bibtex" | "bib" => export_catalog_bibtex(&lib).await?.into_bytes(),
        "xml" => export_catalog_xml(&lib).await?.into_bytes(),
        "epub" => export_catalog_epub(&lib, &args.title).await?,
        other => bail!("unsupported catalog format '{other}' (expected csv, bibtex, xml, or epub)"),
    };
    if let Some(ref out_path) = args.output {
        fs::write(out_path, &bytes)?;
        println!("Wrote {} bytes to {}", bytes.len(), out_path.display());
    } else {
        print!("{}", String::from_utf8_lossy(&bytes));
    }
    Ok(())
}

async fn cmd_saved_searches(lib_path: &Path, args: SavedSearchesArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    if let Some(ref name) = args.delete {
        let deleted = delete_saved_search(&lib, name).await?;
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "deleted": deleted, "name": name }))?
        );
        return Ok(());
    }
    if let Some(ref name) = args.save {
        let Some(ref query) = args.query else {
            bail!("--query is required with --save");
        };
        save_search(&lib, name, query).await?;
    }
    let searches = list_saved_searches(&lib).await?;
    if args.for_machine {
        println!("{}", serde_json::to_string_pretty(&searches)?);
    } else {
        for (k, v) in searches {
            println!("{k}: {v}");
        }
    }
    Ok(())
}

async fn cmd_tweak_epub(lib_path: &Path, args: TweakEpubArgs) -> Result<()> {
    let lib = Library::open(lib_path).await?;
    let book = lib.get_book(args.book_id).await?;
    let Some(fmt) = book
        .formats
        .iter()
        .find(|f| f.format.eq_ignore_ascii_case("EPUB"))
    else {
        bail!("book {} has no EPUB format", args.book_id);
    };
    let bytes = fs::read(&fmt.path)?;
    if let Some(ref entry) = args.read {
        let data = read_epub_entry(&bytes, entry).map_err(|e| anyhow::anyhow!(e))?;
        print!("{}", String::from_utf8_lossy(&data));
        return Ok(());
    }
    if let Some(ref entry) = args.smarten {
        let data = read_epub_entry(&bytes, entry).map_err(|e| anyhow::anyhow!(e))?;
        let text = String::from_utf8_lossy(&data);
        let smart = smarten_punctuation(&text);
        let updated = write_epub_entry(&bytes, entry, smart.as_bytes())
            .map_err(|e| anyhow::anyhow!(e))?;
        lib.attach_format_bytes(book.id, "EPUB", &updated, true).await?;
        println!("Smartened punctuation in {entry}");
        return Ok(());
    }
    if args.check {
        let issues = check_epub_book(&bytes).map_err(|e| anyhow::anyhow!(e))?;
        println!("{}", serde_json::to_string_pretty(&issues)?);
        return Ok(());
    }
    let entries = inspect_epub_entries(&bytes).map_err(|e| anyhow::anyhow!(e))?;
    println!("{}", serde_json::to_string_pretty(&entries)?);
    Ok(())
}

async fn cmd_discover_calibre(args: DiscoverCalibreArgs, plain: bool) -> Result<()> {
    let libraries =
        discover_python_calibre_libraries(args.home.as_deref(), args.config.as_deref()).await;
    if args.for_machine {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "libraries": libraries }))?
        );
        return Ok(());
    }
    if libraries.is_empty() {
        println!("No Python Calibre libraries discovered.");
        return Ok(());
    }
    for lib in &libraries {
        if plain {
            println!(
                "Library: {}. Path: {}. Books: {}. Formats: {:?}. Source: {}.",
                lib.name, lib.path.display(), lib.book_count, lib.format_counts, lib.source_hint
            );
        } else {
            println!(
                "{} ({}) — {} books, source={}",
                lib.name,
                lib.path.display(),
                lib.book_count,
                lib.source_hint
            );
        }
    }
    Ok(())
}

async fn cmd_backup(cli_lib_path: &Option<PathBuf>, args: BackupArgs, plain: bool) -> Result<()> {
    match args.action {
        BackupAction::Create(create) => {
            let lib_path = require_library_path(cli_lib_path.clone())?;
            if let Some(parent) = create.out_path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            let report = create_full_db_backup(
                &lib_path,
                &create.out_path,
                &FullBackupOptions {
                    include_state_dir: create.state_dir,
                    include_user_voices: !create.no_voices,
                    exclude_secrets: true,
                    compress_blobs: true,
                    notes: create.notes,
                },
            )
            .await
            .map_err(|e| anyhow::anyhow!("backup creation failed: {e}"))?;
            if create.for_machine {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else if plain {
                println!(
                    "Backup created at {}. Books: {}. Files: {}. Unique blobs: {}. Stored bytes: {}.",
                    report.backup_path.display(),
                    report.summary.book_count,
                    report.summary.file_count,
                    report.summary.unique_blob_count,
                    report.summary.stored_bytes
                );
            } else {
                println!(
                    "Created backup {} ({} books, {} files, {} unique blobs, {} bytes stored)",
                    report.backup_path.display(),
                    report.summary.book_count,
                    report.summary.file_count,
                    report.summary.unique_blob_count,
                    report.summary.stored_bytes
                );
            }
        }
        BackupAction::Inspect(inspect) => {
            let summary = inspect_full_db_backup(&inspect.backup_path)
                .await
                .map_err(|e| anyhow::anyhow!("backup inspect failed: {e}"))?;
            if inspect.for_machine {
                println!("{}", serde_json::to_string_pretty(&summary)?);
            } else if plain {
                println!(
                    "Backup schema version: {}. Books: {}. Files: {}. Unique blobs: {}. Includes state: {}. Includes voices: {}.",
                    summary.schema_version,
                    summary.book_count,
                    summary.file_count,
                    summary.unique_blob_count,
                    summary.includes_state,
                    summary.includes_voices
                );
            } else {
                println!(
                    "Backup v{} — {} books, {} files, {} blobs ({} / {} bytes stored, state={}, voices={})",
                    summary.schema_version,
                    summary.book_count,
                    summary.file_count,
                    summary.unique_blob_count,
                    summary.stored_bytes,
                    summary.uncompressed_bytes,
                    summary.includes_state,
                    summary.includes_voices
                );
            }
        }
        BackupAction::Verify(verify) => {
            let report = verify_full_db_backup(&verify.backup_path)
                .await
                .map_err(|e| anyhow::anyhow!("backup verify failed: {e}"))?;
            if verify.for_machine {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else if plain {
                println!(
                    "Verification ok: {}. Integrity ok: {}. Manifest ok: {}. Blobs checked: {}. Files checked: {}.",
                    report.ok,
                    report.integrity_ok,
                    report.manifest_ok,
                    report.blobs_checked,
                    report.files_checked
                );
            } else {
                println!(
                    "verify ok={} (integrity={}, manifest={}, blobs={}, files={})",
                    report.ok,
                    report.integrity_ok,
                    report.manifest_ok,
                    report.blobs_checked,
                    report.files_checked
                );
            }
            if !report.ok {
                bail!("backup verification failed: {}", report.errors.join("; "));
            }
        }
        BackupAction::Restore(restore) => {
            let report = restore_full_db_backup(
                &restore.backup_path,
                &restore.target_library,
                restore.target_state.as_deref(),
                restore.overwrite,
            )
            .await
            .map_err(|e| anyhow::anyhow!("backup restore failed: {e}"))?;
            if restore.for_machine {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else if plain {
                println!(
                    "Restored {} files ({} bytes) and {} verified books into {}.",
                    report.restored_files,
                    report.restored_bytes,
                    report.verified_book_count,
                    report.restored_library_dir.display()
                );
            } else {
                println!(
                    "Restored {} files ({} bytes, {} books) to {}",
                    report.restored_files,
                    report.restored_bytes,
                    report.verified_book_count,
                    report.restored_library_dir.display()
                );
            }
        }
    }
    Ok(())
}

async fn cmd_import_mihon_local(args: ImportMihonLocalArgs) -> Result<()> {
    let series_list = scan_mihon_local_source(&args.source)
        .map_err(|e| anyhow::anyhow!("failed to scan Mihon local source: {e}"))?;

    let total_chapters: usize = series_list.iter().map(|s| s.chapters.len()).sum();
    let archive_chapters: usize = series_list
        .iter()
        .flat_map(|s| &s.chapters)
        .filter(|c| c.is_archive)
        .count();
    let loose_chapters = total_chapters - archive_chapters;
    let covers_found = series_list.iter().filter(|s| s.cover_path.is_some()).count();
    let details_found = series_list.iter().filter(|s| s.details.is_some()).count();

    println!(
        "Scanned Mihon local source {}: {} series, {} chapters ({} archive, {} loose), {} covers, {} details.json",
        args.source.display(),
        series_list.len(),
        total_chapters,
        archive_chapters,
        loose_chapters,
        covers_found,
        details_found
    );

    if args.dry_run {
        for series in &series_list {
            let title = series
                .details
                .as_ref()
                .and_then(|d| d.title.as_deref())
                .unwrap_or(&series.folder_name);
            let details_state = if series.details.is_some() {
                "details.json"
            } else {
                "no-details"
            };
            let cover_state = if series.cover_path.is_some() {
                "cover"
            } else {
                "no-cover"
            };
            println!(
                "  [dry-run] {title} ({} chapters, {details_state}, {cover_state})",
                series.chapters.len()
            );
        }
        return Ok(());
    }

    let lib = if args.library.join("metadata.db").is_file() {
        Library::open(&args.library).await?
    } else {
        Library::create(&args.library).await?
    };

    let mut packed_count = 0usize;
    let mut imported_count = 0usize;
    let mut skipped_loose = 0usize;

    for series in &series_list {
        let series_title = series
            .details
            .as_ref()
            .and_then(|d| d.title.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&series.folder_name)
            .to_string();

        let cover_bytes = series
            .cover_path
            .as_deref()
            .and_then(|p| fs::read(p).ok());

        for (idx, chapter) in series.chapters.iter().enumerate() {
            let archive_path = if chapter.is_archive {
                chapter.source_path.clone()
            } else if let Some(ref pack_root) = args.pack_loose_dir {
                let series_out = pack_root.join(sanitize_filename(&series.folder_name));
                let out_path =
                    series_out.join(format!("{}.cbz", sanitize_filename(&chapter.name)));
                pack_mihon_chapter_dir_to_cbz(series, chapter, &out_path).map_err(|e| {
                    anyhow::anyhow!(
                        "failed to pack loose chapter `{}/{}`: {e}",
                        series.folder_name,
                        chapter.name
                    )
                })?;
                packed_count += 1;
                out_path
            } else {
                skipped_loose += 1;
                continue;
            };

            let mut new_book = NewBook::new(format!("{series_title} - {}", chapter.name));
            new_book.series = Some(series_title.clone());
            new_book.series_index = Some(
                chapter
                    .chapter_number
                    .map(f64::from)
                    .unwrap_or((idx + 1) as f64),
            );
            if let Some(ref details) = series.details {
                let mut authors = Vec::new();
                if let Some(ref a) = details.author {
                    let trimmed = a.trim();
                    if !trimmed.is_empty() {
                        authors.push(trimmed.to_string());
                    }
                }
                if let Some(ref a) = details.artist {
                    let trimmed = a.trim();
                    if !trimmed.is_empty() && !authors.contains(&trimmed.to_string()) {
                        authors.push(trimmed.to_string());
                    }
                }
                new_book.authors = authors;
                new_book.tags = details.genre.clone();
                new_book.comments = details.description.clone();
            }
            new_book.format_files = vec![archive_path];

            let created = lib.add_book(new_book).await?;
            if let Some(ref bytes) = cover_bytes {
                let _ = lib.set_cover_bytes(created.id, bytes).await;
            }
            imported_count += 1;
        }
    }

    println!(
        "Imported {imported_count} chapter(s) into {} ({packed_count} loose packed, {skipped_loose} loose skipped)",
        args.library.display()
    );
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let plain = plain_output_enabled(cli.screen_reader);
    let lib_path = if matches!(
        cli.command,
        Commands::SetMetadata(SetMetadataArgs {
            list_fields: true,
            ..
        }) | Commands::Languages(_)
            | Commands::CloneVoice(_)
            | Commands::DiscoverCalibre(_)
            | Commands::Backup(_)
            | Commands::ImportMihonLocal(_)
    ) {
        PathBuf::new()
    } else {
        require_library_path(cli.library_path.clone())?
    };

    match cli.command {
        Commands::List(args) => cmd_list(&lib_path, args).await,
        Commands::Search(args) => cmd_search(&lib_path, args).await,
        Commands::Add(args) => cmd_add(&lib_path, args).await,
        Commands::Remove(args) => cmd_remove(&lib_path, args).await,
        Commands::Export(args) => cmd_export(&lib_path, args).await,
        Commands::SetMetadata(args) => cmd_set_metadata(&lib_path, args).await,
        Commands::CheckLibrary(args) => cmd_check_library(&lib_path, args).await,
        Commands::Research(args) => cmd_research(&lib_path, args, plain).await,
        Commands::GenerateCover(args) => cmd_generate_cover(&lib_path, args, plain).await,
        Commands::CloneVoice(args) => cmd_clone_voice(args),
        Commands::MediaSync(args) => cmd_media_sync(&lib_path, args).await,
        Commands::TranslateBook(args) => cmd_translate_book(&lib_path, args).await,
        Commands::Languages(args) => cmd_languages(args),
        Commands::Catalog(args) => cmd_catalog(&lib_path, args).await,
        Commands::SavedSearches(args) => cmd_saved_searches(&lib_path, args).await,
        Commands::TweakEpub(args) => cmd_tweak_epub(&lib_path, args).await,
        Commands::DiscoverCalibre(args) => cmd_discover_calibre(args, plain).await,
        Commands::Backup(args) => cmd_backup(&cli.library_path, args, plain).await,
        Commands::ShowMetadata(args) => cmd_show_metadata(&lib_path, args).await,
        Commands::CustomColumns(args) => cmd_custom_columns(&lib_path, args).await,
        Commands::AddCustomColumn(args) => cmd_add_custom_column(&lib_path, args).await,
        Commands::SetCustom(args) => cmd_set_custom(&lib_path, args).await,
        Commands::AddFormat(args) => cmd_add_format(&lib_path, args).await,
        Commands::RemoveFormat(args) => cmd_remove_format(&lib_path, args).await,
        Commands::ListCategories(args) => cmd_list_categories(&lib_path, args).await,
        Commands::EmbedMetadata(args) => cmd_embed_metadata(&lib_path, args).await,
        Commands::FtsSearch(args) => cmd_fts_search(&lib_path, args).await,
        Commands::Annotations(args) => cmd_annotations(&lib_path, args).await,
        Commands::VirtualLibraries(args) => cmd_virtual_libraries(&lib_path, args).await,
        Commands::Notes(args) => genesis_cli::tier2::cmd_notes(&lib_path, args).await,
        Commands::ImportMihonLocal(args) => cmd_import_mihon_local(args).await,
    }
}
