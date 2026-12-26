//! Pure-Rust, WASM-safe script utilities for diacritics, cantillation, ruby
//! annotations (Japanese furigana / Chinese pinyin & zhuyin), TTS phonetic
//! flattening, multilingual search normalization, and script detection.

use serde::{Deserialize, Serialize};

use crate::languages::TextDirection;

/// Controls how vocalization and cantillation combining marks are rendered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiacriticDisplayMode {
    /// Preserve all vowel points, tashkeel, cantillation, and pause marks intact.
    #[default]
    Full,
    /// Strip cantillation/pause/honorific marks while keeping core vowel points.
    VowelsOnly,
    /// Strip both cantillation and vocalization marks, keeping base consonants.
    ConsonantalPlain,
}

/// Controls how ruby (furigana / pinyin / zhuyin) annotations are rendered in HTML.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RubyDisplayMode {
    /// Emit `<ruby>base<rp>(</rp><rt>reading</rt><rp>)</rp></ruby>`.
    #[default]
    ShowAbove,
    /// Emit accessible inline `base(reading)` text.
    InlineParentheses,
    /// Hide readings and emit only `base`.
    Hidden,
}

/// A parsed segment of text with an optional ruby reading annotation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RubySegment {
    /// Base text (e.g. Kanji/Hanzi or plain text run).
    pub base: String,
    /// Optional phonetic reading (e.g. furigana hiragana, pinyin, zhuyin).
    pub reading: Option<String>,
}

/// Summary of scripts, marks, and layout recommendations detected in a text sample.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptAnalysis {
    pub has_rtl: bool,
    pub has_hebrew: bool,
    pub has_arabic: bool,
    pub has_syriac: bool,
    pub has_ethiopic: bool,
    pub has_cjk: bool,
    pub has_kana: bool,
    pub has_ruby_markup: bool,
    pub has_tonal_marks: bool,
    pub cantillation_mark_count: usize,
    pub vocalization_mark_count: usize,
    pub recommended_direction: TextDirection,
    pub recommended_font_stack: String,
}

/// Returns `true` if `c` is a cantillation, pause, or Vedic svara mark.
///
/// Covers Hebrew te'amim (`U+0591..=U+05AF`), Arabic Qur'anic honorifics
/// (`U+0610..=U+061A`), Arabic Qur'anic waqf/tajweed (`U+06D6..=U+06ED`),
/// and Vedic svara/cantillation (`U+0951..=U+0954`, `U+1CD0..=U+1CFF`).
#[inline]
pub fn is_cantillation_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0591}'..='\u{05AF}'
            | '\u{0610}'..='\u{061A}'
            | '\u{06D6}'..='\u{06ED}'
            | '\u{0951}'..='\u{0954}'
            | '\u{1CD0}'..='\u{1CFF}'
    )
}

/// Returns `true` if `c` is a vocalization point (niqqud, harakat, Syriac points).
///
/// Covers Hebrew niqqud (`U+05B0..=U+05C7`), Arabic harakat/tashkeel
/// (`U+064B..=U+065F`, `U+0670`), and Syriac vowel/diacritical points
/// (`U+0730..=U+074A`).
#[inline]
pub fn is_vocalization_mark(c: char) -> bool {
    matches!(
        c,
        '\u{05B0}'..='\u{05C7}'
            | '\u{064B}'..='\u{065F}'
            | '\u{0670}'
            | '\u{0730}'..='\u{074A}'
    )
}

/// Filters Semitic vocalization and cantillation/svara marks according to `mode`.
pub fn filter_diacritics(text: &str, mode: DiacriticDisplayMode) -> String {
    match mode {
        DiacriticDisplayMode::Full => text.to_string(),
        DiacriticDisplayMode::VowelsOnly => {
            text.chars().filter(|&c| !is_cantillation_mark(c)).collect()
        }
        DiacriticDisplayMode::ConsonantalPlain => text
            .chars()
            .filter(|&c| !is_cantillation_mark(c) && !is_vocalization_mark(c))
            .collect(),
    }
}

/// Normalizes text for accent- and cantillation-insensitive multilingual search.
///
/// Strips Hebrew/Arabic/Syriac/Vedic cantillation and vocalization marks,
/// removes Arabic tatweel (`U+0640`), folds alef wasla (`ٱ`) to bare alef (`ا`),
/// and lowercases Latin/Cyrillic/Greek letters.
pub fn normalize_for_multilingual_search(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if is_cantillation_mark(c) || is_vocalization_mark(c) || c == '\u{0640}' {
            continue;
        }
        if c == '\u{0671}' {
            out.push('\u{0627}');
            continue;
        }
        for lower in c.to_lowercase() {
            out.push(lower);
        }
    }
    out
}

#[inline]
fn is_cjk_ideograph(c: char) -> bool {
    matches!(
        c,
        '\u{3005}' // 々 iteration mark
            | '\u{3007}' // 〇 ideographic zero
            | '\u{3400}'..='\u{4DBF}' // Extension A
            | '\u{4E00}'..='\u{9FFF}' // Unified Ideographs
            | '\u{F900}'..='\u{FAFF}' // Compatibility Ideographs
            | '\u{20000}'..='\u{2A6DF}' // Extension B
    )
}

#[inline]
fn is_kana(c: char) -> bool {
    matches!(
        c,
        '\u{3040}'..='\u{309F}' // Hiragana
            | '\u{30A0}'..='\u{30FF}' // Katakana
            | '\u{31F0}'..='\u{31FF}' // Katakana Phonetic Extensions
            | '\u{FF66}'..='\u{FF9F}' // Halfwidth Katakana
    )
}

#[inline]
fn is_tonal_indicator(c: char) -> bool {
    matches!(
        c,
        '\u{0300}' // combining grave
            | '\u{0301}' // combining acute
            | '\u{0302}' // combining circumflex
            | '\u{0303}' // combining tilde
            | '\u{0304}' // combining macron
            | '\u{0309}' // combining hook above
            | '\u{030C}' // combining caron
            | '\u{0323}' // combining dot below
            | '\u{0E48}'..='\u{0E4B}' // Thai tone marks
            | '\u{0EC8}'..='\u{0ECB}' // Lao tone marks
            | '\u{1EA0}'..='\u{1EF9}' // Vietnamese Latin Extended Additional
            | '\u{0102}' | '\u{0103}' | '\u{0110}' | '\u{0111}' // Ă ă Đ đ
            | '\u{01A0}' | '\u{01A1}' | '\u{01AF}' | '\u{01B0}' // Ơ ơ Ư ư
            | '\u{01CD}'..='\u{01DC}' // Pinyin caron vowels + ü tones
            | '\u{0101}' | '\u{0113}' | '\u{012B}' | '\u{014D}' | '\u{016B}' // ā ē ī ō ū
            | '\u{00C0}' | '\u{00C1}' | '\u{00C8}' | '\u{00C9}' | '\u{00CC}' | '\u{00CD}'
            | '\u{00D2}' | '\u{00D3}' | '\u{00D9}' | '\u{00DA}'
            | '\u{00E0}' | '\u{00E1}' | '\u{00E8}' | '\u{00E9}' | '\u{00EC}' | '\u{00ED}'
            | '\u{00F2}' | '\u{00F3}' | '\u{00F9}' | '\u{00FA}'
    )
}

fn push_plain(segments: &mut Vec<RubySegment>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = segments.last_mut()
        && last.reading.is_none()
    {
        last.base.push_str(text);
        return;
    }
    segments.push(RubySegment {
        base: text.to_string(),
        reading: None,
    });
}

fn find_tag_ci(haystack: &str, needle_lower: &str) -> Option<usize> {
    let h_bytes = haystack.as_bytes();
    let n_bytes = needle_lower.as_bytes();
    if n_bytes.len() > h_bytes.len() {
        return None;
    }
    for i in 0..=(h_bytes.len() - n_bytes.len()) {
        if h_bytes[i..i + n_bytes.len()].eq_ignore_ascii_case(n_bytes) {
            return Some(i);
        }
    }
    None
}

/// Parses the inner body of an HTML `<ruby>...</ruby>` element into one or more segments.
fn parse_ruby_inner(inner: &str, out: &mut Vec<RubySegment>) {
    let mut rest = inner;
    let mut current_base = String::new();

    while !rest.is_empty() {
        if let Some(lt) = rest.find('<') {
            current_base.push_str(&rest[..lt]);
            let after_lt = &rest[lt..];

            if find_tag_ci(after_lt, "<rp>").is_some_and(|p| p == 0)
                || find_tag_ci(after_lt, "<rp ").is_some_and(|p| p == 0)
            {
                if let Some(gt) = after_lt.find('>') {
                    let body = &after_lt[gt + 1..];
                    if let Some(end_rp) = find_tag_ci(body, "</rp>") {
                        rest = &body[end_rp + 5..];
                        continue;
                    }
                }
            } else if find_tag_ci(after_lt, "<rt>").is_some_and(|p| p == 0)
                || find_tag_ci(after_lt, "<rt ").is_some_and(|p| p == 0)
            {
                if let Some(gt) = after_lt.find('>') {
                    let body = &after_lt[gt + 1..];
                    if let Some(end_rt) = find_tag_ci(body, "</rt>") {
                        let reading = body[..end_rt].trim().to_string();
                        let base = std::mem::take(&mut current_base);
                        if !base.is_empty() {
                            out.push(RubySegment {
                                base,
                                reading: if reading.is_empty() {
                                    None
                                } else {
                                    Some(reading)
                                },
                            });
                        }
                        rest = &body[end_rt + 5..];
                        continue;
                    }
                }
            } else if (find_tag_ci(after_lt, "<rb>").is_some_and(|p| p == 0)
                || find_tag_ci(after_lt, "</rb>").is_some_and(|p| p == 0))
                && let Some(gt) = after_lt.find('>') {
                    rest = &after_lt[gt + 1..];
                    continue;
                }

            // Unknown or malformed tag — keep literal '<' and advance one byte.
            current_base.push('<');
            rest = &after_lt[1..];
        } else {
            current_base.push_str(rest);
            break;
        }
    }

    if !current_base.is_empty() {
        push_plain(out, &current_base);
    }
}

/// Parses HTML `<ruby>`, Aozora Bunko (`｜漢字《かんじ》` and un-piped `漢字《かんじ》`),
/// and bracket (`漢字[かんじ]`) ruby annotations into structured [`RubySegment`]s.
pub fn parse_ruby_text(input: &str) -> Vec<RubySegment> {
    let mut segments = Vec::new();
    let mut plain_buf = String::new();
    let mut rest = input;

    while !rest.is_empty() {
        // 1. HTML <ruby>...</ruby>
        if rest.starts_with('<')
            && (find_tag_ci(rest, "<ruby>").is_some_and(|p| p == 0)
                || find_tag_ci(rest, "<ruby ").is_some_and(|p| p == 0))
            && let Some(open_end) = rest.find('>')
        {
            let body = &rest[open_end + 1..];
            if let Some(close_pos) = find_tag_ci(body, "</ruby>") {
                push_plain(&mut segments, &plain_buf);
                plain_buf.clear();
                parse_ruby_inner(&body[..close_pos], &mut segments);
                rest = &body[close_pos + 7..];
                continue;
            }
        }

        // 2. Aozora Bunko piped: ｜漢字《かんじ》 or |漢字《かんじ》
        if rest.starts_with('｜') || rest.starts_with('|') {
            let pipe_len = rest.chars().next().map_or(1, char::len_utf8);
            let after_pipe = &rest[pipe_len..];
            if let Some(open_g) = after_pipe.find('《') {
                let base = &after_pipe[..open_g];
                let after_open = &after_pipe[open_g + '《'.len_utf8()..];
                if !base.is_empty()
                    && !base.contains('\n')
                    && let Some(close_g) = after_open.find('》')
                {
                    let reading = &after_open[..close_g];
                    if !reading.contains('\n') {
                        push_plain(&mut segments, &plain_buf);
                        plain_buf.clear();
                        segments.push(RubySegment {
                            base: base.to_string(),
                            reading: if reading.is_empty() {
                                None
                            } else {
                                Some(reading.to_string())
                            },
                        });
                        rest = &after_open[close_g + '》'.len_utf8()..];
                        continue;
                    }
                }
            }
        }

        // 3. Un-piped CJK ideographs followed by 《reading》 or [reading]
        let ch = rest.chars().next().unwrap();
        if is_cjk_ideograph(ch) {
            let mut end_idx = 0;
            for (idx, c) in rest.char_indices() {
                if is_cjk_ideograph(c) {
                    end_idx = idx + c.len_utf8();
                } else {
                    break;
                }
            }
            let base = &rest[..end_idx];
            let after_cjk = &rest[end_idx..];

            if let Some(after_open) = after_cjk.strip_prefix('《')
                && let Some(close_g) = after_open.find('》')
            {
                let reading = &after_open[..close_g];
                if !reading.is_empty() && !reading.contains('\n') {
                    push_plain(&mut segments, &plain_buf);
                    plain_buf.clear();
                    segments.push(RubySegment {
                        base: base.to_string(),
                        reading: Some(reading.to_string()),
                    });
                    rest = &after_open[close_g + '》'.len_utf8()..];
                    continue;
                }
            }

            if let Some(after_open) = after_cjk.strip_prefix('[')
                && let Some(close_b) = after_open.find(']')
            {
                let reading = &after_open[..close_b];
                if !reading.is_empty() && !reading.contains('\n') {
                    push_plain(&mut segments, &plain_buf);
                    plain_buf.clear();
                    segments.push(RubySegment {
                        base: base.to_string(),
                        reading: Some(reading.to_string()),
                    });
                    rest = &after_open[close_b + 1..];
                    continue;
                }
            }

            // No ruby suffix: flush the whole CJK run into plain_buf at once so we
            // don't re-match a trailing slice of a longer non-ruby run.
            plain_buf.push_str(base);
            rest = after_cjk;
            continue;
        }

        plain_buf.push(ch);
        rest = &rest[ch.len_utf8()..];
    }

    push_plain(&mut segments, &plain_buf);
    segments
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

/// Renders parsed [`RubySegment`]s into XSS-safe HTML according to `mode`.
pub fn render_ruby_html(segments: &[RubySegment], mode: RubyDisplayMode) -> String {
    let mut out = String::new();
    for seg in segments {
        let base = escape_html(&seg.base);
        match (mode, seg.reading.as_deref().filter(|r| !r.is_empty())) {
            (RubyDisplayMode::ShowAbove, Some(reading)) => {
                let r = escape_html(reading);
                out.push_str("<ruby>");
                out.push_str(&base);
                out.push_str("<rp>(</rp><rt>");
                out.push_str(&r);
                out.push_str("</rt><rp>)</rp></ruby>");
            }
            (RubyDisplayMode::InlineParentheses, Some(reading)) => {
                let r = escape_html(reading);
                out.push_str(&base);
                out.push('(');
                out.push_str(&r);
                out.push(')');
            }
            (RubyDisplayMode::Hidden, _) | (_, None) => {
                out.push_str(&base);
            }
        }
    }
    out
}

/// Flattens ruby-annotated text into phonetic plain text for TTS and screen readers.
///
/// Replaces each ruby-annotated span with its phonetic reading so engines speak
/// Kanji/Hanzi once with the exact intended pronunciation.
pub fn flatten_ruby_for_tts(input: &str) -> String {
    let segments = parse_ruby_text(input);
    let mut out = String::with_capacity(input.len());
    for seg in segments {
        if let Some(reading) = seg.reading.as_deref().filter(|r| !r.is_empty()) {
            out.push_str(reading);
        } else {
            out.push_str(&seg.base);
        }
    }
    out
}

/// Analyzes the scripts, combining marks, and ruby markup present in `text`.
pub fn analyze_script(text: &str) -> ScriptAnalysis {
    let mut has_hebrew = false;
    let mut has_arabic = false;
    let mut has_syriac = false;
    let mut has_ethiopic = false;
    let mut has_cjk = false;
    let mut has_kana = false;
    let mut has_tonal_marks = false;
    let mut cantillation_mark_count = 0usize;
    let mut vocalization_mark_count = 0usize;
    let mut rtl_count = 0usize;
    let mut ltr_count = 0usize;

    for c in text.chars() {
        if is_cantillation_mark(c) {
            cantillation_mark_count += 1;
        }
        if is_vocalization_mark(c) {
            vocalization_mark_count += 1;
        }
        if is_tonal_indicator(c) {
            has_tonal_marks = true;
        }
        match c {
            '\u{0590}'..='\u{05FF}' | '\u{FB1D}'..='\u{FB4F}' => {
                has_hebrew = true;
                if c.is_alphabetic() {
                    rtl_count += 1;
                }
            }
            '\u{0600}'..='\u{06FF}'
            | '\u{0750}'..='\u{077F}'
            | '\u{08A0}'..='\u{08FF}'
            | '\u{FB50}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFF}' => {
                has_arabic = true;
                if c.is_alphabetic() {
                    rtl_count += 1;
                }
            }
            '\u{0700}'..='\u{074F}' => {
                has_syriac = true;
                if c.is_alphabetic() {
                    rtl_count += 1;
                }
            }
            '\u{1200}'..='\u{137F}' | '\u{1380}'..='\u{139F}' | '\u{2D80}'..='\u{2DDF}' => {
                has_ethiopic = true;
                ltr_count += 1;
            }
            c if is_kana(c) => {
                has_kana = true;
                ltr_count += 1;
            }
            c if is_cjk_ideograph(c) => {
                has_cjk = true;
                ltr_count += 1;
            }
            c if c.is_alphabetic() => {
                ltr_count += 1;
            }
            _ => {}
        }
    }

    let has_rtl = has_hebrew || has_arabic || has_syriac;
    let has_ruby_markup = parse_ruby_text(text).iter().any(|s| s.reading.is_some());
    let recommended_direction = if has_rtl && rtl_count >= ltr_count {
        TextDirection::Rtl
    } else {
        TextDirection::Ltr
    };

    let recommended_font_stack = if has_hebrew {
        "'Frank Ruhl Libre', 'SBL Hebrew', 'Taamey Frank CLM', 'Noto Serif Hebrew', 'Noto Sans Hebrew', serif"
    } else if has_syriac {
        "'Noto Sans Syriac', 'Estrangelo Edessa', 'Serto Jerusalem', serif"
    } else if has_arabic {
        "'Noto Naskh Arabic', 'Amiri', 'Noto Sans Arabic', 'Scheherazade New', sans-serif"
    } else if has_ethiopic {
        "'Noto Sans Ethiopic', 'Abyssinica SIL', 'Nyala', sans-serif"
    } else if has_kana {
        "'Noto Sans CJK JP', 'Hiragino Kaku Gothic ProN', 'Yu Gothic', 'Meiryo', sans-serif"
    } else if has_cjk {
        "'Noto Sans CJK SC', 'Noto Sans CJK TC', 'PingFang SC', sans-serif"
    } else {
        "'Noto Sans', 'Charis SIL', 'Inter', system-ui, -apple-system, sans-serif"
    }
    .to_string();

    ScriptAnalysis {
        has_rtl,
        has_hebrew,
        has_arabic,
        has_syriac,
        has_ethiopic,
        has_cjk,
        has_kana,
        has_ruby_markup,
        has_tonal_marks,
        cantillation_mark_count,
        vocalization_mark_count,
        recommended_direction,
        recommended_font_stack,
    }
}
