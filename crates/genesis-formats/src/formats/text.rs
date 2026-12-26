//! Pure-Rust TXT, Markdown, and HTML/XHTML parsers.

use std::collections::HashMap;
use std::path::Path;

use crate::error::Result;
use crate::ir::{Block, BlockKind, Chapter, CoverageStatus, Document, SourceItem};
use crate::markup::{MarkupInput, collect_notices, markup_to_chapters, parse_markup};

/// Decodes UTF-8 (stripping BOM) or falls back to Windows-1252 losslessly for legacy text files.
pub fn decode_text_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = rest
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = rest
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let (cow, _, _) = encoding_rs::WINDOWS_1252.decode(bytes);
    cow.into_owned()
}

fn title_from_name(source_name: &str) -> String {
    Path::new(source_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled")
        .to_string()
}

/// Parses plain text into paragraph/heading/scene-break blocks.
pub fn parse_txt_bytes(bytes: &[u8], source_name: &str) -> Result<Document> {
    let text = decode_text_bytes(bytes).replace("\r\n", "\n").replace('\r', "\n");
    let mut blocks = Vec::new();
    let mut chapters = Vec::new();
    let mut chapter_title = title_from_name(source_name);
    let mut para_buf: Vec<String> = Vec::new();
    let mut para_start_line = 1usize;
    let mut count = 0usize;
    let mut pending_sep = "\n\n".to_string();

    let flush_para = |blocks: &mut Vec<Block>,
                      para_buf: &mut Vec<String>,
                      start_line: usize,
                      pending_sep: &mut String,
                      count: &mut usize| {
        if para_buf.is_empty() {
            return;
        }
        let joined = para_buf
            .drain(..)
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if joined.is_empty() {
            return;
        }
        *count += 1;
        let loc = format!("{source_name}:line {start_line}");
        let mut b = Block::new(format!("{loc}:{count}"), BlockKind::Paragraph, loc, joined);
        b.separator = std::mem::take(pending_sep);
        blocks.push(b);
        *pending_sep = "\n\n".to_string();
    };

    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            flush_para(&mut blocks, &mut para_buf, para_start_line, &mut pending_sep, &mut count);
            continue;
        }
        if is_scene_break(trimmed) {
            flush_para(&mut blocks, &mut para_buf, para_start_line, &mut pending_sep, &mut count);
            count += 1;
            let loc = format!("{source_name}:line {line_no}");
            let mut sb = Block::new(format!("{loc}:{count}"), BlockKind::SceneBreak, loc, trimmed);
            sb.separator = "\n\n\n".to_string();
            blocks.push(sb);
            pending_sep = "\n\n\n".to_string();
            continue;
        }
        if para_buf.is_empty() && looks_like_heading(trimmed) {
            if !blocks.is_empty() {
                chapters.push(Chapter::from_blocks(chapter_title.clone(), std::mem::take(&mut blocks)));
            }
            chapter_title = trimmed.to_string();
            count += 1;
            let loc = format!("{source_name}:line {line_no}");
            let mut h = Block::new(format!("{loc}:{count}"), BlockKind::Heading, loc, trimmed);
            h.separator = "\n\n".to_string();
            blocks.push(h);
            pending_sep = "\n\n".to_string();
            continue;
        }
        if para_buf.is_empty() {
            para_start_line = line_no;
        }
        para_buf.push(trimmed.to_string());
    }
    flush_para(&mut blocks, &mut para_buf, para_start_line, &mut pending_sep, &mut count);

    if !blocks.is_empty() {
        chapters.push(Chapter::from_blocks(chapter_title, blocks));
    }

    let status = if chapters.is_empty() {
        CoverageStatus::Blank
    } else {
        CoverageStatus::Readable
    };
    let mut doc = Document::new(title_from_name(source_name), "TXT", chapters);
    doc.inventory.push(SourceItem::new(source_name, status, ""));
    Ok(doc)
}

/// Parses Markdown using `pulldown-cmark` into canonical blocks supporting ATX/Setext
/// headings, display math (`$$...$$`), horizontal-rule scene breaks, tables, footnotes,
/// blockquotes, code blocks, list items, and inline emphasis/links.
pub fn parse_markdown_bytes(bytes: &[u8], source_name: &str) -> Result<Document> {
    use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

    let text = decode_text_bytes(bytes).replace("\r\n", "\n").replace('\r', "\n");
    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_MATH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_TASKLISTS;

    let mut chapters: Vec<Chapter> = Vec::new();
    let mut blocks: Vec<Block> = Vec::new();
    let mut chapter_title = title_from_name(source_name);
    let mut count = 0usize;
    let mut pending_sep = "\n\n".to_string();

    let mut heading_level: Option<HeadingLevel> = None;
    let mut in_table = false;
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_cell = String::new();
    let mut in_footnote = false;
    let mut in_code_block = false;
    let mut in_emphasis = false;
    let mut in_strong = false;
    let mut block_emphasis = false;
    let mut block_strong = false;
    let mut buf = String::new();
    let mut block_start_offset = 0usize;

    let line_of = |offset: usize| -> usize {
        text[..offset.min(text.len())].bytes().filter(|&b| b == b'\n').count() + 1
    };

    let flush_block = |blocks: &mut Vec<Block>,
                       buf: &mut String,
                       kind: BlockKind,
                       emphasis: &mut bool,
                       strong: &mut bool,
                       pending_sep: &mut String,
                       count: &mut usize,
                       start_offset: usize| {
        let collapsed = if kind == BlockKind::Equation {
            buf.trim().to_string()
        } else {
            buf.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        buf.clear();
        let emp = std::mem::take(emphasis);
        let str_flag = std::mem::take(strong);
        if collapsed.is_empty() && kind != BlockKind::Equation {
            return;
        }
        *count += 1;
        let loc = format!("{source_name}:line {}", line_of(start_offset));
        let mut b = Block::new(format!("{loc}:{count}"), kind, loc, collapsed);
        b.emphasis = emp;
        b.strong = str_flag;
        b.separator = std::mem::take(pending_sep);
        blocks.push(b);
        *pending_sep = "\n\n".to_string();
    };

    let mut in_block_elem = false;
    for (event, range) in Parser::new_ext(&text, opts).into_offset_iter() {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    flush_block(
                        &mut blocks,
                        &mut buf,
                        BlockKind::Paragraph,
                        &mut block_emphasis,
                        &mut block_strong,
                        &mut pending_sep,
                        &mut count,
                        block_start_offset,
                    );
                    heading_level = Some(level);
                    block_start_offset = range.start;
                    in_block_elem = true;
                }
                Tag::Paragraph => {
                    if !in_table && !in_footnote {
                        block_start_offset = range.start;
                        in_block_elem = true;
                    } else if in_footnote && buf.is_empty() {
                        block_start_offset = range.start;
                    }
                }
                Tag::FootnoteDefinition(_) => {
                    flush_block(
                        &mut blocks,
                        &mut buf,
                        BlockKind::Paragraph,
                        &mut block_emphasis,
                        &mut block_strong,
                        &mut pending_sep,
                        &mut count,
                        block_start_offset,
                    );
                    in_footnote = true;
                    block_start_offset = range.start;
                }
                Tag::CodeBlock(_) => {
                    flush_block(
                        &mut blocks,
                        &mut buf,
                        BlockKind::Paragraph,
                        &mut block_emphasis,
                        &mut block_strong,
                        &mut pending_sep,
                        &mut count,
                        block_start_offset,
                    );
                    in_code_block = true;
                    block_start_offset = range.start;
                }
                Tag::Table(_) => {
                    flush_block(
                        &mut blocks,
                        &mut buf,
                        BlockKind::Paragraph,
                        &mut block_emphasis,
                        &mut block_strong,
                        &mut pending_sep,
                        &mut count,
                        block_start_offset,
                    );
                    in_table = true;
                    table_rows.clear();
                    block_start_offset = range.start;
                }
                Tag::TableHead | Tag::TableRow => cur_row.clear(),
                Tag::TableCell => cur_cell.clear(),
                Tag::Item => {
                    if !in_table {
                        flush_block(
                            &mut blocks,
                            &mut buf,
                            BlockKind::Paragraph,
                            &mut block_emphasis,
                            &mut block_strong,
                            &mut pending_sep,
                            &mut count,
                            block_start_offset,
                        );
                        block_start_offset = range.start;
                        in_block_elem = true;
                    }
                }
                Tag::Emphasis => {
                    in_emphasis = true;
                    block_emphasis = true;
                }
                Tag::Strong => {
                    in_strong = true;
                    block_strong = true;
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Heading(_) => {
                    let level = heading_level.take().unwrap_or(HeadingLevel::H1);
                    let heading_text = buf.split_whitespace().collect::<Vec<_>>().join(" ");
                    buf.clear();
                    block_emphasis = false;
                    block_strong = false;
                    in_block_elem = false;
                    if !heading_text.is_empty() {
                        if matches!(level, HeadingLevel::H1 | HeadingLevel::H2) && !blocks.is_empty()
                        {
                            chapters.push(Chapter::from_blocks(
                                chapter_title.clone(),
                                std::mem::take(&mut blocks),
                            ));
                        }
                        if matches!(level, HeadingLevel::H1 | HeadingLevel::H2) {
                            chapter_title = heading_text.clone();
                        }
                        count += 1;
                        let loc = format!("{source_name}:line {}", line_of(block_start_offset));
                        let mut h = Block::new(
                            format!("{loc}:{count}"),
                            BlockKind::Heading,
                            loc,
                            heading_text,
                        );
                        h.separator = "\n\n".to_string();
                        blocks.push(h);
                        pending_sep = "\n\n".to_string();
                    }
                }
                TagEnd::Paragraph => {
                    if in_table {
                        continue;
                    }
                    if in_footnote {
                        if !buf.is_empty() && !buf.ends_with(' ') {
                            buf.push(' ');
                        }
                        continue;
                    }
                    in_block_elem = false;
                    flush_block(
                        &mut blocks,
                        &mut buf,
                        BlockKind::Paragraph,
                        &mut block_emphasis,
                        &mut block_strong,
                        &mut pending_sep,
                        &mut count,
                        block_start_offset,
                    );
                }
                TagEnd::FootnoteDefinition => {
                    in_footnote = false;
                    flush_block(
                        &mut blocks,
                        &mut buf,
                        BlockKind::Note,
                        &mut block_emphasis,
                        &mut block_strong,
                        &mut pending_sep,
                        &mut count,
                        block_start_offset,
                    );
                }
                TagEnd::CodeBlock => {
                    in_code_block = false;
                    flush_block(
                        &mut blocks,
                        &mut buf,
                        BlockKind::Paragraph,
                        &mut block_emphasis,
                        &mut block_strong,
                        &mut pending_sep,
                        &mut count,
                        block_start_offset,
                    );
                }
                TagEnd::Item => {
                    if !in_table {
                        in_block_elem = false;
                        flush_block(
                            &mut blocks,
                            &mut buf,
                            BlockKind::Paragraph,
                            &mut block_emphasis,
                            &mut block_strong,
                            &mut pending_sep,
                            &mut count,
                            block_start_offset,
                        );
                    }
                }
                TagEnd::TableCell => {
                    cur_row.push(cur_cell.split_whitespace().collect::<Vec<_>>().join(" "));
                    cur_cell.clear();
                }
                TagEnd::TableHead | TagEnd::TableRow => {
                    if cur_row.iter().any(|c| !c.is_empty()) {
                        table_rows.push(std::mem::take(&mut cur_row));
                    } else {
                        cur_row.clear();
                    }
                }
                TagEnd::Table => {
                    in_table = false;
                    if !table_rows.is_empty() {
                        let rendered = table_rows
                            .drain(..)
                            .map(|r| r.join(" | "))
                            .collect::<Vec<_>>()
                            .join("; ");
                        count += 1;
                        let loc = format!("{source_name}:line {}", line_of(block_start_offset));
                        let mut tb = Block::new(
                            format!("{loc}:{count}"),
                            BlockKind::Table,
                            loc,
                            rendered,
                        );
                        tb.separator = std::mem::take(&mut pending_sep);
                        blocks.push(tb);
                        pending_sep = "\n\n".to_string();
                    }
                }
                TagEnd::Emphasis => {
                    in_emphasis = false;
                }
                TagEnd::Strong => {
                    in_strong = false;
                }
                _ => {}
            },
            Event::Rule => {
                flush_block(
                    &mut blocks,
                    &mut buf,
                    BlockKind::Paragraph,
                    &mut block_emphasis,
                    &mut block_strong,
                    &mut pending_sep,
                    &mut count,
                    block_start_offset,
                );
                count += 1;
                let loc = format!("{source_name}:line {}", line_of(range.start));
                let mut sb = Block::new(
                    format!("{loc}:{count}"),
                    BlockKind::SceneBreak,
                    loc,
                    "---",
                );
                sb.separator = "\n\n\n".to_string();
                blocks.push(sb);
                pending_sep = "\n\n\n".to_string();
            }
            Event::DisplayMath(tex_cow) => {
                flush_block(
                    &mut blocks,
                    &mut buf,
                    BlockKind::Paragraph,
                    &mut block_emphasis,
                    &mut block_strong,
                    &mut pending_sep,
                    &mut count,
                    block_start_offset,
                );
                let tex = tex_cow.trim().to_string();
                count += 1;
                let loc = format!("{source_name}:line {}", line_of(range.start));
                let mut eq = Block::new(
                    format!("{loc}:{count}"),
                    BlockKind::Equation,
                    loc,
                    format!("$${tex}$$"),
                );
                eq.warning = if tex.is_empty() {
                    "Empty TeX expression".to_string()
                } else {
                    String::new()
                };
                eq.tex = tex;
                eq.separator = std::mem::take(&mut pending_sep);
                blocks.push(eq);
                pending_sep = "\n\n".to_string();
            }
            Event::InlineMath(tex_cow) => {
                let target = if in_table { &mut cur_cell } else { &mut buf };
                target.push('$');
                target.push_str(&tex_cow);
                target.push('$');
            }
            Event::Text(t) | Event::Code(t) => {
                let _ = (in_emphasis, in_strong, in_code_block, in_block_elem);
                let target = if in_table { &mut cur_cell } else { &mut buf };
                target.push_str(&t);
            }
            Event::SoftBreak | Event::HardBreak => {
                let target = if in_table { &mut cur_cell } else { &mut buf };
                if !target.is_empty() && !target.ends_with(' ') {
                    target.push(' ');
                }
            }
            Event::TaskListMarker(checked) => {
                let target = if in_table { &mut cur_cell } else { &mut buf };
                target.push_str(if checked { "[x] " } else { "[ ] " });
            }
            _ => {}
        }
    }

    flush_block(
        &mut blocks,
        &mut buf,
        if in_footnote {
            BlockKind::Note
        } else {
            BlockKind::Paragraph
        },
        &mut block_emphasis,
        &mut block_strong,
        &mut pending_sep,
        &mut count,
        block_start_offset,
    );

    if !blocks.is_empty() {
        chapters.push(Chapter::from_blocks(chapter_title, blocks));
    }

    let notices = collect_notices(&chapters);
    let status = if chapters.is_empty() {
        CoverageStatus::Blank
    } else {
        CoverageStatus::Readable
    };
    let mut doc = Document::new(title_from_name(source_name), "MD", chapters);
    doc.inventory.push(SourceItem::new(source_name, status, ""));
    doc.notices = notices;
    Ok(doc)
}

/// Parses HTML/XHTML bytes through the shared tolerant markup DOM and section extractor.
pub fn parse_html_bytes(bytes: &[u8], source_name: &str) -> Result<Document> {
    let html = decode_text_bytes(bytes);
    let dom = parse_markup(&html);
    let title = dom
        .find_first("title")
        .map(|t| t.iter_text().split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| title_from_name(source_name));
    let lang = dom
        .find_first("html")
        .and_then(|h| h.lang())
        .unwrap_or("en")
        .to_string();
    let anchors = HashMap::new();
    let mut inventory = Vec::new();
    let chapters = markup_to_chapters(
        vec![(source_name.to_string(), MarkupInput::Parsed(dom))],
        &anchors,
        &lang,
        &mut inventory,
    );
    let notices = collect_notices(&chapters);
    let mut doc = Document::new(title, "HTML", chapters);
    doc.language = lang;
    doc.inventory = inventory;
    doc.notices = notices;
    Ok(doc)
}

fn is_scene_break(line: &str) -> bool {
    if line == "---" || line == "***" || line == "___" {
        return true;
    }
    let non_space: Vec<char> = line.chars().filter(|c| !c.is_whitespace()).collect();
    if non_space.is_empty() {
        return false;
    }
    if non_space.len() == 1 && matches!(non_space[0], '⁂' | '❦') {
        return true;
    }
    non_space.len() >= 3
        && non_space
            .iter()
            .all(|c| matches!(c, '*' | '#' | '•' | '⁂' | '❦' | '-' | '_'))
}

fn looks_like_heading(line: &str) -> bool {
    if line.len() >= 100 {
        return false;
    }
    let lower = line.to_ascii_lowercase();
    if matches!(lower.as_str(), "prologue" | "epilogue" | "introduction") {
        return true;
    }
    for prefix in ["chapter ", "part ", "book "] {
        if lower.starts_with(prefix) && line.len() > prefix.len() {
            return true;
        }
    }
    false
}
