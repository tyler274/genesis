//! E-book and audiobook metadata writers.

pub mod cbz;
pub mod docx;
pub mod epub;
pub mod fb2;
pub mod htmlz;
pub mod kepub;
pub mod metadata;
pub mod mobi;
pub mod pdf;
pub mod rtf;
pub mod text;
pub mod txtz;

pub use cbz::{write_cbz_bytes, write_cbz_file};
pub use docx::{write_docx_bytes, write_docx_file};
pub use epub::{write_epub_bytes, write_epub_file};
pub use fb2::{write_fb2_bytes, write_fb2_file};
pub use htmlz::{write_htmlz_bytes, write_htmlz_file};
pub use kepub::{write_kepub_bytes, write_kepub_file};
pub use metadata::{
    ChapterMarker, ReadAlongBundle, ReadAlongInterval, ReadAlongPassage, ReadAlongPassageKind,
    escape_ffmetadata, write_ffmetadata, write_ffmetadata_file, write_readalong_json,
    write_readalong_json_file,
};
pub use mobi::{write_azw3_bytes, write_azw3_file, write_mobi_bytes, write_mobi_file};
pub use pdf::{write_pdf_bytes, write_pdf_file};
pub use rtf::{write_rtf_bytes, write_rtf_file};
pub use text::{write_text, write_text_file};
pub use txtz::{write_txtz_bytes, write_txtz_file};
