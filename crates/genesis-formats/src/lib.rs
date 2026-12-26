#![deny(warnings)]
//! Pure-Rust e-book formats, canonical Block IR, dialogue splitter, and MathML/TeX speech engine.

pub mod director_split;
pub mod error;
pub mod extra_formats;
pub mod formats;
pub mod ir;
pub mod markup;
pub mod math_speech;
pub mod mihon;
pub mod news;
pub mod polish;
pub mod tweak_book;
pub mod writers;

pub use director_split::{Passage, PassageKind, batches, passages, quotation_spans};
pub use error::{FormatError, Result};
pub use extra_formats::{
    ConvertOptions, apply_convert_options, extract_toc_entries, parse_htmlz_bytes, parse_odt_bytes,
    parse_rtf_bytes, parse_txtz_bytes,
};
pub use formats::{
    BookFormat, ComicArchiveManifest, ComicInfoMetadata, ComicPageEntry, ComicPageMeta, OcrHook,
    OcrRegion, detect_format, extract_comic_cover, extract_comic_page, extract_cover,
    extract_cover_bytes, inspect_comic_archive, parse_bytes, parse_comic_info_xml, parse_file,
    render_comic_info_xml, sniff_image_dimensions,
};
pub use ir::{
    Block, BlockKind, Chapter, CoalescedReaderBlock, CoverageStatus, Document, SourceItem,
    TextSpan, block_span, chapter_text, check_block_coverage, check_spans, coalesce_reader_blocks,
    utf8_to_utf16_offset, utf16_to_utf8_offset,
};
pub use math_speech::{Reading, render as render_math, script_matches, transcript_matches, warning_text};
pub use mihon::{
    MIHON_BACKUP_SCHEMA_VERSION, MihonBackupBookCategory, MihonBackupBundle, MihonBackupCategory,
    MihonBackupChapterState, MihonBackupReaderOverride, MihonBackupTrackerLink, MihonDetailsJson,
    MihonScannedChapter, MihonScannedSeries, MihonSeriesStatus, extract_chapter_number,
    natural_chapter_cmp, pack_mihon_chapter_dir_bytes, pack_mihon_chapter_dir_to_cbz,
    parse_mihon_details_json, scan_mihon_local_source,
};
pub use news::{NewsArticle, NewsIssue, issue_to_document, issue_to_epub_bytes, parse_feed_xml};
pub use polish::{
    EpubMetadataUpdate, PolishOptions, PolishReport, embed_docx_metadata, embed_fb2_metadata,
    embed_htmlz_metadata, embed_txtz_metadata, polish_epub_bytes, polish_epub_with_options,
};
pub use tweak_book::{
    BookCheckIssue, BookCheckSeverity, DEFAULT_MAX_SAVEPOINTS, EpubEntryInfo, SavepointManager,
    SavepointMeta, TocEntry, check_epub_book, edit_epub_toc, inspect_epub_entries,
    read_epub_entry, repack_epub, smarten_punctuation, unpack_epub, write_epub_entry,
};
pub use writers::{
    ChapterMarker, ReadAlongBundle, ReadAlongInterval, ReadAlongPassage, ReadAlongPassageKind,
    escape_ffmetadata, write_azw3_bytes, write_azw3_file, write_cbz_bytes, write_cbz_file,
    write_docx_bytes, write_docx_file, write_epub_bytes, write_epub_file, write_fb2_bytes,
    write_fb2_file, write_ffmetadata, write_ffmetadata_file, write_htmlz_bytes, write_htmlz_file,
    write_kepub_bytes, write_kepub_file, write_mobi_bytes, write_mobi_file, write_pdf_bytes,
    write_pdf_file, write_readalong_json, write_readalong_json_file, write_rtf_bytes,
    write_rtf_file, write_text, write_text_file, write_txtz_bytes, write_txtz_file,
};
