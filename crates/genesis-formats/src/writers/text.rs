//! Plain UTF-8 text writer.

use std::fmt::Write as _;
use std::path::Path;

use crate::error::Result;
use crate::ir::Document;

/// Serializes a canonical [`Document`] to plain UTF-8 text.
///
/// Chapter titles are separated by blank lines; blocks inside each chapter emit their
/// canonical `chapter.text` representation (preserving `[Equation at ...]` placeholders
/// for structured review safety).
pub fn write_text(doc: &Document) -> String {
    let mut out = String::new();
    if !doc.title.is_empty() {
        let _ = writeln!(out, "{}\n", doc.title);
    }
    for (idx, ch) in doc.chapters.iter().enumerate() {
        if idx > 0 {
            out.push_str("\n\n");
        }
        if !ch.title.is_empty() && !ch.text.starts_with(&ch.title) {
            let _ = writeln!(out, "{}\n", ch.title);
        }
        out.push_str(&ch.text);
        out.push('\n');
    }
    out
}

/// Writes a canonical [`Document`] to a plain-text file.
pub fn write_text_file(doc: &Document, path: &Path) -> Result<()> {
    std::fs::write(path, write_text(doc))?;
    Ok(())
}
