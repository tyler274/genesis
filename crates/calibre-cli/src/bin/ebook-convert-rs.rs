#![deny(warnings)]
//! `ebook-convert-rs` — Pure-Rust e-book format converter backed by `calibre-formats`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use calibre_formats::{
    ChapterMarker, Passage, check_spans, parse_file, parse_htmlz_bytes, parse_odt_bytes,
    parse_rtf_bytes, parse_txtz_bytes, passages, write_azw3_file, write_docx_file, write_epub_file,
    write_fb2_file, write_ffmetadata_file, write_htmlz_file, write_kepub_file, write_mobi_file,
    write_pdf_file, write_rtf_file, write_text_file, write_txtz_file,
};
use clap::{Parser, ValueEnum};
use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum OutputFormat {
    Epub,
    Kepub,
    Htmlz,
    Txtz,
    Fb2,
    Docx,
    Pdf,
    Rtf,
    Mobi,
    Azw3,
    Txt,
    Json,
    Ffmetadata,
}

#[derive(Debug, Parser)]
#[command(
    name = "ebook-convert-rs",
    version,
    about = "Convert EPUB/KEPUB/HTML/HTMLZ/TXT/TXTZ/MD/RTF/ODT/DOCX/DOCM/FB2/FBZ/PDF/AZW3/MOBI to EPUB 3, KEPUB, HTMLZ, TXTZ, FB2, DOCX, PDF, RTF, MOBI, AZW3, TXT, JSON IR, or FFMETADATA1"
)]
struct Cli {
    /// Input e-book file path.
    input: PathBuf,
    /// Output file path.
    output: PathBuf,
    /// Explicit output format (defaults to inferring from output extension).
    #[arg(long = "to", value_enum)]
    to: Option<OutputFormat>,
    /// Override document title in output metadata.
    #[arg(long)]
    title: Option<String>,
    /// Override document authors in output metadata (split on '&').
    #[arg(long)]
    author: Option<String>,
    /// Include directed dialogue/narration passages when emitting JSON IR.
    #[arg(long = "include-passages")]
    include_passages: bool,
    /// Verify UTF-8/UTF-16 passage span invariants before writing output.
    #[arg(long = "check-spans")]
    check_spans: bool,
    /// Print compact JSON conversion summary to stderr.
    #[arg(long)]
    verbose: bool,
}

fn infer_output_format(path: &Path) -> Result<OutputFormat> {
    if let Some(name) = path.file_name().and_then(|n| n.to_str())
        && name.to_ascii_lowercase().ends_with(".kepub.epub")
    {
        return Ok(OutputFormat::Kepub);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("epub") => Ok(OutputFormat::Epub),
        Some("kepub") => Ok(OutputFormat::Kepub),
        Some("htmlz") => Ok(OutputFormat::Htmlz),
        Some("txtz") => Ok(OutputFormat::Txtz),
        Some("fb2") => Ok(OutputFormat::Fb2),
        Some("docx") => Ok(OutputFormat::Docx),
        Some("pdf") => Ok(OutputFormat::Pdf),
        Some("rtf") => Ok(OutputFormat::Rtf),
        Some("mobi") => Ok(OutputFormat::Mobi),
        Some("azw3") | Some("kf8") => Ok(OutputFormat::Azw3),
        Some("txt") | Some("text") => Ok(OutputFormat::Txt),
        Some("json") => Ok(OutputFormat::Json),
        Some("ffmetadata") | Some("ffmeta") => Ok(OutputFormat::Ffmetadata),
        Some(other) => bail!(
            "unsupported output extension '.{other}'; expected epub, kepub, htmlz, txtz, fb2, docx, pdf, rtf, mobi, azw3, txt, json, or ffmetadata (or pass --to)"
        ),
        None => bail!("cannot infer output format from '{}'; pass --to", path.display()),
    }
}

fn primary_author(authors: &[String]) -> String {
    if authors.is_empty() {
        "Unknown".to_string()
    } else {
        authors.join(" & ")
    }
}

fn chapter_index_from_passage(p: &Passage) -> usize {
    p.id.split('.')
        .next()
        .and_then(|s| s.parse::<usize>().ok())
        .and_then(|n| n.checked_sub(1))
        .unwrap_or(0)
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let out_fmt = match cli.to {
        Some(f) => f,
        None => infer_output_format(&cli.output)?,
    };

    let input_ext = cli
        .input
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    let input_name = cli
        .input
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("book");
    let mut doc = match input_ext.as_deref() {
        Some("htmlz") => {
            let raw = fs::read(&cli.input)
                .with_context(|| format!("failed to read '{}'", cli.input.display()))?;
            parse_htmlz_bytes(&raw, input_name)
                .with_context(|| format!("failed to parse HTMLZ '{}'", cli.input.display()))?
        }
        Some("txtz") => {
            let raw = fs::read(&cli.input)
                .with_context(|| format!("failed to read '{}'", cli.input.display()))?;
            parse_txtz_bytes(&raw, input_name)
                .with_context(|| format!("failed to parse TXTZ '{}'", cli.input.display()))?
        }
        Some("rtf") => {
            let raw = fs::read(&cli.input)
                .with_context(|| format!("failed to read '{}'", cli.input.display()))?;
            parse_rtf_bytes(&raw, input_name)
                .with_context(|| format!("failed to parse RTF '{}'", cli.input.display()))?
        }
        Some("odt") => {
            let raw = fs::read(&cli.input)
                .with_context(|| format!("failed to read '{}'", cli.input.display()))?;
            parse_odt_bytes(&raw, input_name)
                .with_context(|| format!("failed to parse ODT '{}'", cli.input.display()))?
        }
        _ => parse_file(&cli.input, None)
            .with_context(|| format!("failed to parse '{}'", cli.input.display()))?,
    };

    if let Some(title) = cli.title {
        doc.title = title;
    }
    if let Some(author) = cli.author {
        doc.authors = author
            .split('&')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
    }

    let computed_passages =
        if cli.check_spans || (out_fmt == OutputFormat::Json && cli.include_passages) {
            Some(passages(&doc.chapters))
        } else {
            None
        };

    if cli.check_spans
        && let Some(ref ps) = computed_passages {
            for (ch_idx, ch) in doc.chapters.iter().enumerate() {
                let ch_parts: Vec<Passage> = ps
                    .iter()
                    .filter(|p| chapter_index_from_passage(p) == ch_idx)
                    .cloned()
                    .collect();
                check_spans(&ch.text, &ch_parts, &ch.title)
                    .with_context(|| format!("passage span verification failed for '{}'", ch.title))?;
            }
        }

    if let Some(parent) = cli.output.parent()
        && !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }

    let author_str = primary_author(&doc.authors);
    match out_fmt {
        OutputFormat::Epub => {
            write_epub_file(&doc, &cli.output)
                .with_context(|| format!("failed to write EPUB '{}'", cli.output.display()))?;
        }
        OutputFormat::Kepub => {
            write_kepub_file(&doc, &cli.output)
                .with_context(|| format!("failed to write KEPUB '{}'", cli.output.display()))?;
        }
        OutputFormat::Htmlz => {
            write_htmlz_file(&doc, &cli.output)
                .with_context(|| format!("failed to write HTMLZ '{}'", cli.output.display()))?;
        }
        OutputFormat::Txtz => {
            write_txtz_file(&doc, &cli.output)
                .with_context(|| format!("failed to write TXTZ '{}'", cli.output.display()))?;
        }
        OutputFormat::Fb2 => {
            write_fb2_file(&doc, &cli.output)
                .with_context(|| format!("failed to write FB2 '{}'", cli.output.display()))?;
        }
        OutputFormat::Docx => {
            write_docx_file(&doc, &cli.output)
                .with_context(|| format!("failed to write DOCX '{}'", cli.output.display()))?;
        }
        OutputFormat::Pdf => {
            write_pdf_file(&doc, &cli.output)
                .with_context(|| format!("failed to write PDF '{}'", cli.output.display()))?;
        }
        OutputFormat::Rtf => {
            write_rtf_file(&doc, &cli.output)
                .with_context(|| format!("failed to write RTF '{}'", cli.output.display()))?;
        }
        OutputFormat::Mobi => {
            write_mobi_file(&doc, &cli.output)
                .with_context(|| format!("failed to write MOBI '{}'", cli.output.display()))?;
        }
        OutputFormat::Azw3 => {
            write_azw3_file(&doc, &cli.output)
                .with_context(|| format!("failed to write AZW3 '{}'", cli.output.display()))?;
        }
        OutputFormat::Txt => {
            write_text_file(&doc, &cli.output)
                .with_context(|| format!("failed to write TXT '{}'", cli.output.display()))?;
        }
        OutputFormat::Json => {
            let payload = if cli.include_passages {
                json!({
                    "document": doc,
                    "passages": computed_passages.as_deref().unwrap_or(&[]),
                })
            } else {
                serde_json::to_value(&doc)?
            };
            fs::write(&cli.output, serde_json::to_string_pretty(&payload)?)?;
        }
        OutputFormat::Ffmetadata => {
            let sample_rate = 24_000u32;
            let mut cursor = 0u64;
            let mut markers = Vec::with_capacity(doc.chapters.len());
            for ch in &doc.chapters {
                let est_secs = (ch.text.chars().count() as f64 / 15.0).max(1.0);
                let frames = (est_secs * sample_rate as f64).round() as u64;
                let end = cursor + frames.max(1);
                markers.push(ChapterMarker {
                    start_frame: cursor,
                    end_frame: end,
                    title: ch.title.clone(),
                });
                cursor = end;
            }
            if markers.is_empty() {
                markers.push(ChapterMarker {
                    start_frame: 0,
                    end_frame: sample_rate as u64,
                    title: doc.title.clone(),
                });
            }
            write_ffmetadata_file(
                &cli.output,
                &doc.title,
                &author_str,
                sample_rate,
                &markers,
                true,
            )?;
        }
    }

    if cli.verbose {
        eprintln!(
            "{}",
            json!({
                "input": cli.input,
                "output": cli.output,
                "format": format!("{out_fmt:?}").to_lowercase(),
                "title": doc.title,
                "authors": doc.authors,
                "chapters": doc.chapters.len(),
                "blocks": doc.chapters.iter().map(|c| c.blocks.len()).sum::<usize>(),
                "passages": computed_passages.as_ref().map(|p| p.len()),
            })
        );
    }

    Ok(())
}
