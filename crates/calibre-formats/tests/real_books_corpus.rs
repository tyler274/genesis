//! Read-only real-library corpus test over diverse books in `~/Documents/Books/Books/`.
//!
//! STRICTLY READ-ONLY: never writes, touches, or creates any file inside `~/Documents/Books`.
//! Gracefully skips any book path missing on the current host so CI stays green.

use std::path::Path;

use calibre_formats::{CoverageStatus, extract_cover, parse_file};

const BOOKS_ROOT: &str = "/home/luluco/Documents/Books/Books";

const SAMPLE_BOOKS: &[&str] = &[
    "Sacred-and-Terrible-Air.epub",
    "Sacred-and-Terrible-Air.pdf",
    "Design and Implementation of the FreeBSD Operating System, The, 2_e.epub",
    "Thomas H. Cormen, Charles E. Leiserson, Ronald L. Rivest, Cliffo - Introduction to Algorithms (2022, The MIT Press).epub",
    "Thomas H. Cormen, Charles E. Leiserson, Ronald L. Rivest, Cliffo - Introduction to Algorithms (2022, The MIT Press) - libgen.li.pdf",
    "Thomas H. Cormen, Charles E. Leiserson, Ronald L. Rivest, Cliffo - Introduction to Algorithms (2022, The MIT Press).azw3",
    "Ronen Bergman/Ronen Bergman - Rise and Kill First_ The Secret History of Israel’s Targeted Assassinations-Random House (2018).epub",
    "Michael Livingston/Origins of The Wheel of Time.pdf",
    "(Linguistic Studies in Ancient West Semitic_ 3) Pierre Bordreuil_ Dennis Pardee - A Manual of Ugaritic-Penn State University Press (2009).pdf",
    "IRS Tax Books/p526.epub",
    "The Lord of the Rings_ The Fellowship of the Ring, The Two Towers, The Return of the King_ The Lord of the Rings Omnibus (50th Anniversary ed) (UK).epub",
];

#[test]
#[ignore = "reads local ~/Documents/Books/Books corpus (strictly read-only)"]
fn real_books_corpus_parse_and_cover_report() {
    let root = Path::new(BOOKS_ROOT);
    if !root.is_dir() {
        eprintln!("Skipping real_books_corpus: {BOOKS_ROOT} not present on this host.");
        return;
    }

    println!(
        "\n{:<60} | {:>5} | {:>4} | {:>8} | {:>7} | {:>10} | {:<18}",
        "Book", "Fmt", "Chs", "Readable", "Unres.", "TotalChars", "Cover"
    );
    println!("{}", "-".repeat(130));

    let mut parsed_count = 0usize;
    let mut failed = Vec::new();

    for rel in SAMPLE_BOOKS {
        let path = root.join(rel);
        if !path.is_file() {
            println!("{:<60} | SKIP (not found)", truncate(rel, 60));
            continue;
        }
        let display_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(rel);
        let cover_status = match extract_cover(&path) {
            Ok(Some((mime, bytes))) => format!("{mime} ({}B)", bytes.len()),
            Ok(None) => "none".to_string(),
            Err(e) => format!("err: {e}"),
        };

        match parse_file(&path, None) {
            Ok(doc) => {
                parsed_count += 1;
                let chs = doc.chapters.len();
                let all_blocks = doc.all_blocks();
                let readable_blocks = all_blocks.iter().filter(|b| b.warning.is_empty()).count();
                let unresolved_items = doc
                    .inventory
                    .iter()
                    .filter(|i| i.status == CoverageStatus::Unresolved)
                    .count();
                let total_chars: usize = doc.chapters.iter().map(|c| c.text.chars().count()).sum();
                println!(
                    "{:<60} | {:>5} | {:>4} | {:>8} | {:>7} | {:>10} | {:<18}",
                    truncate(display_name, 60),
                    doc.format,
                    chs,
                    readable_blocks,
                    unresolved_items,
                    total_chars,
                    cover_status,
                );
            }
            Err(e) => {
                println!(
                    "{:<60} | {:>5} | FAIL: {e} | cover={cover_status}",
                    truncate(display_name, 60),
                    path.extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("?")
                        .to_ascii_uppercase(),
                );
                failed.push((display_name.to_string(), e.to_string()));
            }
        }
    }

    println!("{}", "-".repeat(130));
    println!("Parsed OK: {parsed_count}, Failed: {}", failed.len());
    for (name, err) in &failed {
        eprintln!("  FAILURE: {name}: {err}");
    }
    assert!(parsed_count > 0, "expected at least one real book to parse");
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(3)).collect();
        out.push_str("...");
        out
    }
}
