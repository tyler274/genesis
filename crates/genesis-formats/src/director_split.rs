//! Dialogue quote-span splitter and passage builder mirroring
//! `calibre-voicebox/integrations/calibre/director.py::{quotation_spans, passages, batches}`.

use serde::{Deserialize, Serialize};

use crate::ir::{Chapter, utf8_to_utf16_offset};

/// Classification of a narration passage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PassageKind {
    Narration,
    Dialogue,
    Attribution,
}

/// Directed narration passage carrying exact UTF-8 byte and UTF-16 code-unit offsets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Passage {
    pub id: String,
    pub scene: String,
    pub kind: PassageKind,
    pub text: String,
    /// Inclusive UTF-8 byte offset within the chapter's `text`.
    pub source_start: usize,
    /// Exclusive UTF-8 byte offset within the chapter's `text`.
    pub source_end: usize,
    /// Inclusive UTF-16 code-unit offset within the chapter's `text`.
    pub source_utf16_start: usize,
    /// Exclusive UTF-16 code-unit offset within the chapter's `text`.
    pub source_utf16_end: usize,
    pub paragraph_end: bool,
    /// ID of the first passage of a quoted turn, even across chunk boundaries.
    #[serde(default)]
    pub turn: String,
}

fn quote_closer(ch: char) -> Option<char> {
    match ch {
        '“' => Some('”'),
        '‘' => Some('’'),
        '"' => Some('"'),
        '\'' => Some('\''),
        _ => None,
    }
}

/// Returns UTF-8 byte ranges `(start, end)` for top-level quoted speech inside `line`.
///
/// Mirrors `director.py::quotation_spans`: preserves alternating quote levels, ignores
/// intra-word apostrophes (`don't`, `O’Brien`), ignores plural possessives (`dogs'`),
/// and treats leading apostrophes inside double quotes (`“'Tis late”`) cleanly.
pub fn quotation_spans(line: &str) -> Vec<(usize, usize)> {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut stack: Vec<char> = Vec::new();
    let mut start_char_idx = 0usize;
    let mut start_byte = 0usize;
    let mut out = Vec::new();

    for (i, &(byte_idx, ch)) in chars.iter().enumerate() {
        let prev = if i > 0 { Some(chars[i - 1].1) } else { None };
        let next = chars.get(i + 1).map(|&(_, c)| c);

        // Intra-word apostrophe: don't, O’Brien
        if matches!(ch, '\'' | '’')
            && prev.is_some_and(char::is_alphanumeric)
            && next.is_some_and(char::is_alphanumeric)
        {
            continue;
        }

        // A leading apostrophe in “'Tis late” is not a nested opening quote.
        if matches!(ch, '”' | '"')
            && stack.len() >= 2
            && stack[stack.len() - 2] == ch
            && stack[stack.len() - 1] == '\''
        {
            stack.pop();
        }

        if stack.last().copied() == Some(ch) {
            stack.pop();
            if stack.is_empty() && i > start_char_idx + 1 {
                out.push((start_byte, byte_idx + ch.len_utf8()));
            }
        } else if let Some(closer) = quote_closer(ch) {
            // Plural possessive: students'
            if ch == '\'' && prev.is_some_and(char::is_alphanumeric) {
                continue;
            }
            if stack.is_empty() {
                start_char_idx = i;
                start_byte = byte_idx;
            }
            stack.push(closer);
        }
    }

    out
}

fn find_char_split(line: &str, a: usize, b: usize) -> usize {
    let slice = &line[a..b];
    let char_count = slice.chars().count();
    if char_count <= 400 {
        return b;
    }
    // Map char indices 160 and 400 to UTF-8 byte offsets within line.
    let mut min_byte = a;
    let mut max_byte = b;
    for (ci, (rel_b, _)) in slice.char_indices().enumerate() {
        if ci == 160 {
            min_byte = a + rel_b;
        }
        if ci == 400 {
            max_byte = a + rel_b;
            break;
        }
    }
    match line[min_byte..max_byte].rfind(' ') {
        Some(rel) => min_byte + rel,
        None => min_byte,
    }
}

/// Splits chapters into directed [`Passage`] records preserving exact UTF-8 and UTF-16 spans.
///
/// Mirrors `director.py::passages`.
pub fn passages(chapters: &[Chapter]) -> Vec<Passage> {
    let mut out = Vec::new();
    for (ch_idx, ch) in chapters.iter().enumerate() {
        let chapter_num = ch_idx + 1;
        let technical = ch.is_technical();
        let mut scene = 1usize;
        let text = &ch.text;
        let mut line_num = 0usize;
        let mut pos = 0usize;

        while pos < text.len() {
            // Skip newline runs.
            let nl_start = pos;
            while pos < text.len() && text.as_bytes()[pos] == b'\n' {
                pos += 1;
            }
            if pos >= text.len() {
                break;
            }
            let line_start = pos;
            let nl_count = line_start - nl_start;
            if nl_count >= 3 && line_num > 0 {
                scene += 1;
            }
            let line_end = text[line_start..]
                .find('\n')
                .map_or(text.len(), |rel| line_start + rel);
            pos = line_end;
            line_num += 1;

            let line = &text[line_start..line_end];
            let quotes = if technical {
                Vec::new()
            } else {
                quotation_spans(line)
            };

            let mut spans: Vec<(usize, usize, PassageKind)> = Vec::new();
            let mut offset = 0usize;
            for &(left, right) in &quotes {
                spans.push((offset, left, PassageKind::Attribution));
                spans.push((left, right, PassageKind::Dialogue));
                offset = right;
            }
            let tail_kind = if quotes.is_empty() {
                PassageKind::Narration
            } else {
                PassageKind::Attribution
            };
            spans.push((offset, line.len(), tail_kind));

            for (mut a, b, kind) in spans {
                let turn_char_offset = line[..a].chars().count();
                let turn = if kind == PassageKind::Dialogue {
                    format!("{chapter_num}.{line_num}.{turn_char_offset}")
                } else {
                    String::new()
                };

                while a < b {
                    let end = find_char_split(line, a, b);
                    let raw = &line[a..end];
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        let lead = raw.len() - raw.trim_start().len();
                        let abs_start = line_start + a + lead;
                        let abs_end = abs_start + trimmed.len();
                        let start_chars = line[..(a + lead)].chars().count();
                        let u16_start = utf8_to_utf16_offset(text, abs_start);
                        let u16_end = u16_start + trimmed.encode_utf16().count();
                        let paragraph_end = line[end..].trim().is_empty();
                        out.push(Passage {
                            id: format!("{chapter_num}.{line_num}.{start_chars}"),
                            scene: format!("{chapter_num}.{scene}"),
                            kind,
                            text: trimmed.to_string(),
                            source_start: abs_start,
                            source_end: abs_end,
                            source_utf16_start: u16_start,
                            source_utf16_end: u16_end,
                            paragraph_end,
                            turn: turn.clone(),
                        });
                    }
                    a = if end == a { b } else { end };
                }
            }
        }
    }
    out
}

/// Groups passages into direction batches respecting scene boundaries, 4500-char limit, and 24-item limit.
pub fn batches(parts: &[Passage]) -> Vec<Vec<Passage>> {
    let mut result = Vec::new();
    let mut group: Vec<Passage> = Vec::new();
    let mut length = 0usize;

    for p in parts {
        if !group.is_empty()
            && (p.scene != group[group.len() - 1].scene
                || length + p.text.chars().count() > 4500
                || group.len() >= 24)
        {
            result.push(std::mem::take(&mut group));
            length = 0;
        }
        length += p.text.chars().count();
        group.push(p.clone());
    }
    if !group.is_empty() {
        result.push(group);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Block, BlockKind, check_spans};

    #[test]
    fn quotation_spans_matches_director_rules() {
        let line = "“'Tis late,” said O’Brien, “and I don't know the students' names.”";
        let spans = quotation_spans(line);
        assert_eq!(spans.len(), 2);
        assert_eq!(&line[spans[0].0..spans[0].1], "“'Tis late,”");
        assert_eq!(
            &line[spans[1].0..spans[1].1],
            "“and I don't know the students' names.”"
        );
    }

    #[test]
    fn quotation_spans_nested_quotes() {
        let line = "“She said ‘hello’ yesterday,” Tom replied.";
        let spans = quotation_spans(line);
        assert_eq!(spans.len(), 1);
        assert_eq!(&line[spans[0].0..spans[0].1], "“She said ‘hello’ yesterday,”");
    }

    #[test]
    fn passages_preserve_exact_spans_and_scenes() {
        let ch = Chapter::from_blocks(
            "One",
            vec![
                Block::new("1", BlockKind::Paragraph, "p1", "He whispered, “Go now.”"),
                {
                    let mut b = Block::new("2", BlockKind::SceneBreak, "hr", "");
                    b.separator = "\n\n\n".into();
                    b
                },
                {
                    let mut b = Block::new("3", BlockKind::Paragraph, "p2", "Silence fell.");
                    b.separator = "\n\n\n".into();
                    b
                },
            ],
        );
        let parts = passages(std::slice::from_ref(&ch));
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].kind, PassageKind::Attribution);
        assert_eq!(parts[1].kind, PassageKind::Dialogue);
        assert_eq!(parts[1].scene, "1.1");
        assert_eq!(parts[2].kind, PassageKind::Narration);
        assert_eq!(parts[2].scene, "1.2");
        check_spans(&ch.text, &parts, "One").expect("valid spans");
    }

    #[test]
    fn technical_chapter_disables_dialogue_splitting() {
        let ch = Chapter::from_blocks(
            "Math",
            vec![
                Block::new("1", BlockKind::Paragraph, "p1", "Consider \"force\"."),
                Block::new("2", BlockKind::Equation, "eq1", "F=ma"),
            ],
        );
        let parts = passages(&[ch]);
        assert!(parts.iter().all(|p| p.kind == PassageKind::Narration));
    }
}
