//! Pure-Rust PDF embedded text stream/operator extractor with structured [`OcrHook`].
//!
//! Supports PDF 1.5+ compressed object streams (`/ObjStm`), cross-reference streams (`/XRef`),
//! `/FlateDecode` (including PNG/TIFF predictors and raw deflate fallback), `/ASCII85Decode`,
//! `/ASCIIHexDecode`, filter pipelines, indirect `/Contents` arrays, Form XObjects,
//! per-font CID/UTF-16BE `ToUnicode` CMaps (including `beginbfrange` arrays and ligatures),
//! `/Info` metadata, and `/Outlines` chapter bookmarks.
//!
//! Pages with no embedded text (or sparse text accompanied by non-text drawing/image
//! operators) invoke the attached [`OcrHook`] if provided; otherwise they are marked
//! [`CoverageStatus::Unresolved`] with a warning block. Blank pages are marked
//! [`CoverageStatus::Blank`].

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use flate2::read::{DeflateDecoder, ZlibDecoder};
use regex::Regex;

use crate::error::{FormatError, Result};
use crate::ir::{Block, BlockKind, Chapter, CoverageStatus, Document, SourceItem};

const MAX_DECOMPRESSED_STREAM: u64 = 32 * 1024 * 1024;
const SPARSE_CHAR_THRESHOLD: usize = 80;
const MAX_FORM_DEPTH: usize = 4;

static PDF_SYMBOL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\u{FFFD}\u{E000}-\u{F8FF}=<>≤≥≠≈±∑∫√∞∇∂\^²³]").expect("pdf symbol regex")
});
static PDF_INFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\w\s*[+−×÷]\s*\w").expect("pdf infix regex"));
static PDF_CAPTION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:fig(?:ure)?\.?|table)\s+\w+").expect("pdf caption regex"));
static PDF_NOTE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:footnote|note)\b|^[*†‡]\s").expect("pdf note regex"));
static PAGE_NUMBER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:page\s*)?[-–]?\s*\d+(?:\s*(?:/|of)\s*\d+)?\s*[-–]?$")
        .expect("page number regex")
});
static HEADING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:chapter|part|book)\s+\S+|^(?:prologue|epilogue|introduction)$")
        .expect("heading regex")
});

/// Recognized text region returned by an [`OcrHook`].
#[derive(Debug, Clone, PartialEq)]
pub struct OcrRegion {
    pub text: String,
    pub bbox: Option<[f64; 4]>,
    pub confidence: Option<f64>,
}

/// Optional OCR backend invoked for scanned or sparse PDF pages.
pub trait OcrHook: Send + Sync {
    /// Recognizes text on a 1-based `page_number` of `pdf_bytes`.
    fn recognize_page(&self, page_number: usize, pdf_bytes: &[u8]) -> Result<Vec<OcrRegion>>;
}

#[derive(Debug, Clone)]
struct PdfObj<'a> {
    dict: Cow<'a, [u8]>,
    stream: Option<&'a [u8]>,
}

#[derive(Debug, Clone)]
struct ToUnicodeMap {
    /// Maps 1-byte or 2-byte character codes to UTF-8 strings.
    by_len: [HashMap<u32, String>; 2], // index 0 = 1-byte, index 1 = 2-byte
    /// Whether this font uses 2-byte (CID / Identity-H) codes primarily.
    prefer_two_byte: bool,
}

impl ToUnicodeMap {
    fn is_empty(&self) -> bool {
        self.by_len[0].is_empty() && self.by_len[1].is_empty()
    }

    fn decode(&self, raw: &[u8]) -> String {
        let mut out = String::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            if (self.prefer_two_byte || !self.by_len[1].is_empty()) && i + 1 < raw.len() {
                let two = u32::from(u16::from_be_bytes([raw[i], raw[i + 1]]));
                if let Some(s) = self.by_len[1].get(&two) {
                    out.push_str(s);
                    i += 2;
                    continue;
                }
                if self.prefer_two_byte {
                    // For CID/2-byte fonts, skip unmapped pairs cleanly instead of emitting garbage.
                    i += 2;
                    continue;
                }
            }
            if let Some(s) = self.by_len[0].get(&u32::from(raw[i])) {
                out.push_str(s);
            } else {
                let (cow, _, _) = encoding_rs::WINDOWS_1252.decode(&raw[i..i + 1]);
                out.push_str(&cow);
            }
            i += 1;
        }
        out
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if haystack.len() < needle.len() {
        return None;
    }
    let first = needle[0];
    let mut i = 0usize;
    let limit = haystack.len() - needle.len();
    while i <= limit {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(haystack.len());
    }
    if haystack.len() < needle.len() {
        return None;
    }
    let first = needle[0];
    let mut i = haystack.len() - needle.len();
    loop {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

/// Find the byte position of the top-level `stream` keyword following a PDF object dict.
fn find_stream_keyword(data: &[u8], start: usize, end: usize) -> Option<(usize, usize)> {
    let slice = &data[start..end];
    let mut i = 0usize;
    let mut dict_depth = 0i32;
    let mut in_string = 0i32;
    let mut in_hex = false;
    let mut in_comment = false;

    while i < slice.len() {
        let b = slice[i];
        if in_comment {
            if b == b'\n' || b == b'\r' {
                in_comment = false;
            }
            i += 1;
            continue;
        }
        if in_string > 0 {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'(' {
                in_string += 1;
            } else if b == b')' {
                in_string -= 1;
            }
            i += 1;
            continue;
        }
        if in_hex {
            if b == b'>' {
                in_hex = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'%' => {
                in_comment = true;
                i += 1;
            }
            b'(' => {
                in_string = 1;
                i += 1;
            }
            b'<' => {
                if i + 1 < slice.len() && slice[i + 1] == b'<' {
                    dict_depth += 1;
                    i += 2;
                } else {
                    in_hex = true;
                    i += 1;
                }
            }
            b'>' => {
                if i + 1 < slice.len() && slice[i + 1] == b'>' {
                    dict_depth = (dict_depth - 1).max(0);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            b's' if dict_depth == 0 && slice[i..].starts_with(b"stream") => {
                let prev_ok = i == 0
                    || matches!(slice[i - 1], b' ' | b'\t' | b'\r' | b'\n' | b'>' | b']');
                let after = i + 6;
                if prev_ok && after < slice.len() {
                    if slice[after] == b'\r' && after + 1 < slice.len() && slice[after + 1] == b'\n'
                    {
                        return Some((start + i, start + after + 2));
                    }
                    if slice[after] == b'\n' || slice[after] == b'\r' {
                        return Some((start + i, start + after + 1));
                    }
                }
                i += 1;
            }
            b'e' if dict_depth == 0 && slice[i..].starts_with(b"endobj") => {
                return None;
            }
            _ => i += 1,
        }
    }
    None
}

/// Extract a direct (non-indirect) integer value for `key` from a PDF dict byte slice.
fn extract_direct_int(dict: &[u8], key: &[u8]) -> Option<i64> {
    let mut pos = 0usize;
    while let Some(rel) = find_subslice(&dict[pos..], key) {
        let abs = pos + rel;
        let after = abs + key.len();
        if after < dict.len() {
            let next = dict[after];
            if !matches!(next, b' ' | b'\t' | b'\r' | b'\n' | b'-' | b'+' | b'0'..=b'9') {
                pos = after;
                continue;
            }
        }
        let mut p = after;
        while p < dict.len() && matches!(dict[p], b' ' | b'\t' | b'\r' | b'\n') {
            p += 1;
        }
        let num_start = p;
        if p < dict.len() && matches!(dict[p], b'-' | b'+') {
            p += 1;
        }
        while p < dict.len() && dict[p].is_ascii_digit() {
            p += 1;
        }
        if p == num_start {
            return None;
        }
        let val_slice = &dict[num_start..p];
        // Make sure this isn't an indirect reference `N G R`.
        let mut look = p;
        while look < dict.len() && matches!(dict[look], b' ' | b'\t') {
            look += 1;
        }
        let g_start = look;
        while look < dict.len() && dict[look].is_ascii_digit() {
            look += 1;
        }
        if look > g_start {
            while look < dict.len() && matches!(dict[look], b' ' | b'\t') {
                look += 1;
            }
            if look < dict.len() && dict[look] == b'R' {
                return None;
            }
        }
        return std::str::from_utf8(val_slice).ok()?.parse::<i64>().ok();
    }
    None
}

fn parse_top_level_objects<'a>(data: &'a [u8]) -> BTreeMap<u32, PdfObj<'a>> {
    let mut objs = BTreeMap::new();
    let mut i = 0usize;
    while i < data.len() {
        if !data[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        if i > 0 && !matches!(data[i - 1], b' ' | b'\t' | b'\r' | b'\n' | b'%' | b'>' | b']') {
            while i < data.len() && data[i].is_ascii_digit() {
                i += 1;
            }
            continue;
        }
        let num_start = i;
        while i < data.len() && data[i].is_ascii_digit() {
            i += 1;
        }
        if i - num_start > 10 {
            continue;
        }
        let Ok(obj_num) = std::str::from_utf8(&data[num_start..i])
            .unwrap_or("")
            .parse::<u32>()
        else {
            continue;
        };
        if i >= data.len() || !matches!(data[i], b' ' | b'\t' | b'\r' | b'\n') {
            continue;
        }
        while i < data.len() && matches!(data[i], b' ' | b'\t') {
            i += 1;
        }
        let gen_start = i;
        while i < data.len() && data[i].is_ascii_digit() {
            i += 1;
        }
        if i == gen_start || i - gen_start > 6 {
            continue;
        }
        while i < data.len() && matches!(data[i], b' ' | b'\t') {
            i += 1;
        }
        if !data[i..].starts_with(b"obj") {
            continue;
        }
        let after_obj = i + 3;
        if after_obj < data.len()
            && !matches!(
                data[after_obj],
                b' ' | b'\t' | b'\r' | b'\n' | b'<' | b'[' | b'/' | b'('
            )
        {
            continue;
        }

        // First locate `stream` (before any `endobj`) within a generous header scan window.
        let scan_end = (after_obj + 65536).min(data.len());
        if let Some((dict_end, s_start)) = find_stream_keyword(data, after_obj, scan_end) {
            let dict_bytes = &data[after_obj..dict_end];
            let declared_len = extract_direct_int(dict_bytes, b"/Length")
                .filter(|&l| l >= 0)
                .map(|l| l as usize);

            let (s_end, next_i) = if let Some(len) = declared_len {
                let candidate = s_start.saturating_add(len).min(data.len());
                let check_end = (candidate + 64).min(data.len());
                if let Some(rel) = find_subslice(&data[candidate..check_end], b"endstream") {
                    let after_es = candidate + rel + 9;
                    let after_eo = find_subslice(&data[after_es..(after_es + 64).min(data.len())], b"endobj")
                        .map_or(after_es, |r| after_es + r + 6);
                    (candidate, after_eo)
                } else {
                    // Declared length was wrong/approximate; scan forward to endstream.
                    let es = find_subslice(&data[s_start..], b"endstream")
                        .map_or(data.len(), |r| s_start + r);
                    let mut te = es;
                    while te > s_start && matches!(data[te - 1], b'\r' | b'\n') {
                        te -= 1;
                    }
                    let eo = find_subslice(&data[es..(es + 64).min(data.len())], b"endobj")
                        .map_or(es, |r| es + r + 6);
                    (te, eo)
                }
            } else {
                let es = find_subslice(&data[s_start..], b"endstream")
                    .map_or(data.len(), |r| s_start + r);
                let mut te = es;
                while te > s_start && matches!(data[te - 1], b'\r' | b'\n') {
                    te -= 1;
                }
                let eo = find_subslice(&data[es..(es + 64).min(data.len())], b"endobj")
                    .map_or(es, |r| es + r + 6);
                (te, eo)
            };

            objs.insert(
                obj_num,
                PdfObj {
                    dict: Cow::Borrowed(dict_bytes),
                    stream: Some(&data[s_start..s_end]),
                },
            );
            i = next_i;
            continue;
        }

        // Non-stream object: scan to `endobj`.
        let Some(endobj_rel) = find_subslice(&data[after_obj..], b"endobj") else {
            break;
        };
        let body_end = after_obj + endobj_rel;
        objs.insert(
            obj_num,
            PdfObj {
                dict: Cow::Borrowed(&data[after_obj..body_end]),
                stream: None,
            },
        );
        i = body_end + 6;
    }
    objs
}

/// Decompress PDF 1.5+ `/ObjStm` compressed object streams and merge their objects into `objs`.
fn expand_object_streams<'a>(objs: &mut BTreeMap<u32, PdfObj<'a>>) {
    let objstm_ids: Vec<u32> = objs
        .iter()
        .filter(|(_, o)| o.stream.is_some() && dict_has_type(&o.dict, "ObjStm"))
        .map(|(&id, _)| id)
        .collect();

    for id in objstm_ids {
        let (dict, raw_stream) = {
            let obj = &objs[&id];
            (obj.dict.clone(), obj.stream.unwrap())
        };
        let Some(n) = extract_direct_int(&dict, b"/N").filter(|&v| v > 0 && v < 100_000) else {
            continue;
        };
        let Some(first) = extract_direct_int(&dict, b"/First").filter(|&v| v >= 0) else {
            continue;
        };
        let Some(decoded) = decode_stream_bytes(&dict, raw_stream) else {
            continue;
        };
        let first_usize = first as usize;
        if first_usize > decoded.len() {
            continue;
        }
        let header = String::from_utf8_lossy(&decoded[..first_usize]);
        let nums: Vec<usize> = header
            .split_whitespace()
            .filter_map(|t| t.parse::<usize>().ok())
            .collect();
        let count = (n as usize).min(nums.len() / 2);
        let mut entries: Vec<(u32, usize)> = Vec::with_capacity(count);
        for k in 0..count {
            entries.push((nums[k * 2] as u32, first_usize + nums[k * 2 + 1]));
        }
        for k in 0..entries.len() {
            let (child_id, start) = entries[k];
            let end = entries
                .get(k + 1)
                .map_or(decoded.len(), |&(_, next_s)| next_s)
                .min(decoded.len());
            if start >= end {
                continue;
            }
            // Don't overwrite top-level objects which represent newer incremental updates.
            objs.entry(child_id).or_insert_with(|| PdfObj {
                        dict: Cow::Owned(decoded[start..end].to_vec()),
                        stream: None,
                    });
        }
    }
}

fn dict_has_type(dict: &[u8], type_name: &str) -> bool {
    let needle1 = format!("/Type /{type_name}");
    let needle2 = format!("/Type/{type_name}");
    for pat in [needle1.as_bytes(), needle2.as_bytes()] {
        let mut pos = 0;
        while let Some(rel) = find_subslice(&dict[pos..], pat) {
            let abs = pos + rel;
            let next = dict.get(abs + pat.len()).copied();
            if next.is_none_or(|b| !b.is_ascii_alphanumeric()) {
                return true;
            }
            pos = abs + pat.len();
        }
    }
    false
}

/// Extract indirect object IDs referenced directly after `key` inside `dict`.
fn extract_refs_after_key(dict: &[u8], key: &str) -> Vec<u32> {
    let Some(pos) = find_key_pos(dict, key.as_bytes()) else {
        return Vec::new();
    };
    let rest = &dict[pos + key.len()..];
    let trimmed = trim_leading_ws(rest);
    if let Some(after_bracket) = trimmed.strip_prefix(b"[") {
        let end = after_bracket
            .iter()
            .position(|&b| b == b']')
            .unwrap_or(after_bracket.len());
        return parse_obj_refs(&after_bracket[..end]);
    }
    // Single indirect reference `N G R`.
    let end = trimmed
        .iter()
        .position(|&b| matches!(b, b'/' | b'>' | b']'))
        .unwrap_or(trimmed.len());
    parse_obj_refs(&trimmed[..end])
}

/// Resolve a key whose value may be a single ref, inline array of refs, OR an indirect ref to an array!
fn resolve_ref_list(objs: &BTreeMap<u32, PdfObj<'_>>, dict: &[u8], key: &str) -> Vec<u32> {
    let refs = extract_refs_after_key(dict, key);
    if refs.len() == 1
        && let Some(target) = objs.get(&refs[0])
            && target.stream.is_none() {
                let t = trim_leading_ws(&target.dict);
                if let Some(after_bracket) = t.strip_prefix(b"[") {
                    let end = after_bracket
                        .iter()
                        .position(|&b| b == b']')
                        .unwrap_or(after_bracket.len());
                    let inner = parse_obj_refs(&after_bracket[..end]);
                    if !inner.is_empty() {
                        return inner;
                    }
                }
            }
    refs
}

fn find_key_pos(dict: &[u8], key: &[u8]) -> Option<usize> {
    let mut pos = 0usize;
    while let Some(rel) = find_subslice(&dict[pos..], key) {
        let abs = pos + rel;
        let next = dict.get(abs + key.len()).copied();
        if next.is_none_or(|b| !b.is_ascii_alphanumeric()) {
            return Some(abs);
        }
        pos = abs + key.len();
    }
    None
}

fn trim_leading_ws(mut s: &[u8]) -> &[u8] {
    while let Some(&b) = s.first() {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            s = &s[1..];
        } else {
            break;
        }
    }
    s
}

fn parse_obj_refs(slice: &[u8]) -> Vec<u32> {
    let s = String::from_utf8_lossy(slice);
    let tokens: Vec<&str> = s.split_whitespace().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 2 < tokens.len() {
        if (tokens[i + 2] == "R" || tokens[i + 2].starts_with('R'))
            && let Ok(id) = tokens[i].parse::<u32>()
                && tokens[i + 1].bytes().all(|b| b.is_ascii_digit()) {
                    out.push(id);
                    i += 3;
                    continue;
                }
        i += 1;
    }
    out
}

/// Extract the balanced `<< ... >>` sub-dictionary immediately after `key`.
fn extract_subdict<'a>(dict: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let pos = find_key_pos(dict, key.as_bytes())?;
    let rest = trim_leading_ws(&dict[pos + key.len()..]);
    if !rest.starts_with(b"<<") {
        return None;
    }
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < rest.len() {
        if rest[i] == b'<' && rest.get(i + 1) == Some(&b'<') {
            depth += 1;
            i += 2;
        } else if rest[i] == b'>' && rest.get(i + 1) == Some(&b'>') {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return Some(&rest[..i]);
            }
        } else {
            i += 1;
        }
    }
    Some(rest)
}

fn extract_filter_names(dict: &[u8]) -> Vec<String> {
    let Some(pos) = find_key_pos(dict, b"/Filter") else {
        return Vec::new();
    };
    let rest = trim_leading_ws(&dict[pos + 7..]);
    if let Some(after_bracket) = rest.strip_prefix(b"[") {
        let end = after_bracket
            .iter()
            .position(|&b| b == b']')
            .unwrap_or(after_bracket.len());
        let s = String::from_utf8_lossy(&after_bracket[..end]);
        return s
            .split('/')
            .skip(1)
            .filter_map(|t| t.split_whitespace().next().map(str::to_string))
            .collect();
    }
    if let Some(after_slash) = rest.strip_prefix(b"/") {
        let end = after_slash
            .iter()
            .position(|&b| !b.is_ascii_alphanumeric())
            .unwrap_or(after_slash.len());
        if end > 0 {
            return vec![String::from_utf8_lossy(&after_slash[..end]).into_owned()];
        }
    }
    Vec::new()
}

fn decode_ascii_hex(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() / 2);
    let mut hi: Option<u8> = None;
    for &b in raw {
        if b == b'>' {
            break;
        }
        if b.is_ascii_whitespace() {
            continue;
        }
        let n = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => continue,
        };
        match hi {
            None => hi = Some(n),
            Some(h) => {
                out.push((h << 4) | n);
                hi = None;
            }
        }
    }
    if let Some(h) = hi {
        out.push(h << 4);
    }
    out
}

fn decode_ascii85(raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(raw.len());
    let mut group = [0u8; 5];
    let mut count = 0usize;
    let mut i = 0usize;
    while i < raw.len() {
        let b = raw[i];
        i += 1;
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'~' {
            break;
        }
        if b == b'z' && count == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(&b) {
            return None;
        }
        group[count] = b - b'!';
        count += 1;
        if count == 5 {
            let mut val = 0u64;
            for &g in &group {
                val = val * 85 + u64::from(g);
            }
            if val > u32::MAX as u64 {
                return None;
            }
            out.extend_from_slice(&(val as u32).to_be_bytes());
            count = 0;
        }
    }
    if count > 1 {
        for slot in &mut group[count..] {
            *slot = 84;
        }
        let mut val = 0u64;
        for &g in &group {
            val = val * 85 + u64::from(g);
        }
        let bytes = (val as u32).to_be_bytes();
        out.extend_from_slice(&bytes[..count - 1]);
    }
    Some(out)
}

fn decode_flate(raw: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = ZlibDecoder::new(raw);
    let mut out = Vec::new();
    if decoder
        .by_ref()
        .take(MAX_DECOMPRESSED_STREAM + 1)
        .read_to_end(&mut out)
        .is_ok()
        && (out.len() as u64) <= MAX_DECOMPRESSED_STREAM
        && !out.is_empty()
    {
        return Some(out);
    }
    // Fallback to raw deflate (some PDF producers omit zlib header).
    out.clear();
    let mut raw_dec = DeflateDecoder::new(raw);
    if raw_dec
        .by_ref()
        .take(MAX_DECOMPRESSED_STREAM + 1)
        .read_to_end(&mut out)
        .is_ok()
        && (out.len() as u64) <= MAX_DECOMPRESSED_STREAM
    {
        return Some(out);
    }
    None
}

fn apply_png_predictor(data: &[u8], predictor: i64, columns: usize, bpp: usize) -> Vec<u8> {
    if predictor < 10 || columns == 0 || bpp == 0 {
        return data.to_vec();
    }
    let row_bytes = columns * bpp;
    let stride = row_bytes + 1;
    if stride == 0 || data.len() < stride {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity((data.len() / stride) * row_bytes);
    let mut prev = vec![0u8; row_bytes];
    let mut cur = vec![0u8; row_bytes];

    for chunk in data.chunks(stride) {
        if chunk.len() < 2 {
            break;
        }
        let filter = chunk[0];
        let src = &chunk[1..];
        let n = src.len().min(row_bytes);
        match filter {
            0 => cur[..n].copy_from_slice(&src[..n]),
            1 => {
                for i in 0..n {
                    let left = if i >= bpp { cur[i - bpp] } else { 0 };
                    cur[i] = src[i].wrapping_add(left);
                }
            }
            2 => {
                for i in 0..n {
                    cur[i] = src[i].wrapping_add(prev[i]);
                }
            }
            3 => {
                for i in 0..n {
                    let left = if i >= bpp { u16::from(cur[i - bpp]) } else { 0 };
                    let up = u16::from(prev[i]);
                    cur[i] = src[i].wrapping_add(((left + up) / 2) as u8);
                }
            }
            4 => {
                for i in 0..n {
                    let a = if i >= bpp { i32::from(cur[i - bpp]) } else { 0 };
                    let b = i32::from(prev[i]);
                    let c = if i >= bpp { i32::from(prev[i - bpp]) } else { 0 };
                    let p = a + b - c;
                    let pa = (p - a).abs();
                    let pb = (p - b).abs();
                    let pc = (p - c).abs();
                    let pr = if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    };
                    cur[i] = src[i].wrapping_add(pr as u8);
                }
            }
            _ => cur[..n].copy_from_slice(&src[..n]),
        }
        out.extend_from_slice(&cur[..n]);
        prev[..n].copy_from_slice(&cur[..n]);
    }
    out
}

fn decode_stream_bytes(dict: &[u8], raw: &[u8]) -> Option<Vec<u8>> {
    let filters = extract_filter_names(dict);
    if filters.is_empty() {
        return Some(raw.to_vec());
    }
    let mut data = raw.to_vec();
    for f in &filters {
        data = match f.as_str() {
            "FlateDecode" | "Fl" => {
                let decoded = decode_flate(&data)?;
                if let Some(parms) = extract_subdict(dict, "/DecodeParms") {
                    let pred = extract_direct_int(parms, b"/Predictor").unwrap_or(1);
                    if pred >= 10 {
                        let cols = extract_direct_int(parms, b"/Columns").unwrap_or(1).max(1) as usize;
                        let colors = extract_direct_int(parms, b"/Colors").unwrap_or(1).max(1) as usize;
                        let bpc = extract_direct_int(parms, b"/BitsPerComponent").unwrap_or(8).max(1) as usize;
                        let bpp = (colors * bpc).div_ceil(8);
                        apply_png_predictor(&decoded, pred, cols, bpp)
                    } else {
                        decoded
                    }
                } else {
                    decoded
                }
            }
            "ASCIIHexDecode" | "AHx" => decode_ascii_hex(&data),
            "ASCII85Decode" | "A85" => decode_ascii85(&data)?,
            _ => return None,
        };
    }
    Some(data)
}

fn decode_stream(obj: &PdfObj<'_>) -> Option<Vec<u8>> {
    decode_stream_bytes(&obj.dict, obj.stream?)
}

fn parse_tounicode_cmap(cmap_bytes: &[u8]) -> ToUnicodeMap {
    let text = String::from_utf8_lossy(cmap_bytes);
    let mut one_byte = HashMap::new();
    let mut two_byte = HashMap::new();
    let mut in_bfchar = false;
    let mut in_bfrange = false;
    let mut two_byte_codespace = false;
    let mut in_codespace = false;

    for line in text.lines() {
        let t = line.trim();
        if t.ends_with("begincodespacerange") {
            in_codespace = true;
            continue;
        }
        if t == "endcodespacerange" {
            in_codespace = false;
            continue;
        }
        if in_codespace {
            let hexes = extract_angle_hexes(t);
            if let Some(first) = hexes.first() {
                let len = first.bytes().filter(|b| b.is_ascii_hexdigit()).count();
                if len >= 4 {
                    two_byte_codespace = true;
                }
            }
            continue;
        }
        if t.ends_with("beginbfchar") {
            in_bfchar = true;
            continue;
        }
        if t == "endbfchar" {
            in_bfchar = false;
            continue;
        }
        if t.ends_with("beginbfrange") {
            in_bfrange = true;
            continue;
        }
        if t == "endbfrange" {
            in_bfrange = false;
            continue;
        }
        if in_bfchar {
            let hexes = extract_angle_hexes(t);
            let mut idx = 0;
            while idx + 1 < hexes.len() {
                let src_hex = hexes[idx];
                let dst_hex = hexes[idx + 1];
                let src_digits = src_hex.bytes().filter(|b| b.is_ascii_hexdigit()).count();
                if let (Some(src), Some(dst)) = (hex_to_u32(src_hex), decode_utf16be_hex(dst_hex)) {
                    if src_digits >= 4 {
                        two_byte.insert(src, dst);
                    } else {
                        one_byte.insert(src, dst);
                    }
                }
                idx += 2;
            }
        } else if in_bfrange {
            let hexes = extract_angle_hexes(t);
            if hexes.len() >= 3 {
                let src_digits = hexes[0].bytes().filter(|b| b.is_ascii_hexdigit()).count();
                let target = if src_digits >= 4 {
                    &mut two_byte
                } else {
                    &mut one_byte
                };
                if t.contains('[') {
                    // Array form: `<srcLo> <srcHi> [<dst1> <dst2> ...]`
                    if let Some(start) = hex_to_u32(hexes[0]) {
                        for (offset, dst_hex) in hexes[2..].iter().enumerate() {
                            if let Some(dst) = decode_utf16be_hex(dst_hex) {
                                target.insert(start.saturating_add(offset as u32), dst);
                            }
                        }
                    }
                } else if let (Some(start), Some(end), Some(dst_start)) =
                    (hex_to_u32(hexes[0]), hex_to_u32(hexes[1]), decode_utf16be_hex_bytes(hexes[2]))
                {
                    let count = end.saturating_sub(start).min(4096);
                    if dst_start.len() >= 2 {
                        let base_u16 = u16::from_be_bytes([dst_start[0], dst_start[1]]);
                        let prefix: Vec<u16> = dst_start[..dst_start.len() - 2]
                            .as_chunks::<2>().0.iter()
                            .map(|c| u16::from_be_bytes([c[0], c[1]]))
                            .collect();
                        let last_u16 = u16::from_be_bytes([
                            dst_start[dst_start.len() - 2],
                            dst_start[dst_start.len() - 1],
                        ]);
                        let base = if prefix.is_empty() { base_u16 } else { last_u16 };
                        for offset in 0..=count {
                            let Some(code_unit) = base.checked_add(offset as u16) else {
                                break;
                            };
                            let mut units = prefix.clone();
                            units.push(code_unit);
                            target.insert(
                                start + offset,
                                String::from_utf16_lossy(&units),
                            );
                        }
                    }
                }
            }
        }
    }

    ToUnicodeMap {
        prefer_two_byte: two_byte_codespace || (!two_byte.is_empty() && one_byte.is_empty()),
        by_len: [one_byte, two_byte],
    }
}

fn extract_angle_hexes(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(l) = rest.find('<') {
        let after = &rest[l + 1..];
        let Some(r) = after.find('>') else { break };
        out.push(&after[..r]);
        rest = &after[r + 1..];
    }
    out
}

fn hex_to_u32(hex: &str) -> Option<u32> {
    let clean: String = hex.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.is_empty() || clean.len() > 8 {
        return None;
    }
    u32::from_str_radix(&clean, 16).ok()
}

fn decode_hex_bytes(hex: &str) -> Vec<u8> {
    let clean: Vec<u8> = hex.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
    let mut out = Vec::with_capacity(clean.len().div_ceil(2));
    let mut i = 0;
    while i < clean.len() {
        let hi = hex_nibble(clean[i]);
        let lo = if i + 1 < clean.len() {
            hex_nibble(clean[i + 1])
        } else {
            0
        };
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

fn decode_utf16be_hex_bytes(hex: &str) -> Option<Vec<u8>> {
    let b = decode_hex_bytes(hex);
    if b.is_empty() { None } else { Some(b) }
}

fn hex_nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => 0,
    }
}

fn decode_utf16be_hex(hex: &str) -> Option<String> {
    let bytes = decode_hex_bytes(hex);
    if bytes.is_empty() {
        return None;
    }
    if bytes.len() == 1 {
        return Some((bytes[0] as char).to_string());
    }
    let u16s: Vec<u16> = bytes
        .as_chunks::<2>().0.iter()
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    Some(String::from_utf16_lossy(&u16s))
}

fn decode_pdf_text_string(raw: &[u8]) -> String {
    if let Some(rest) = raw.strip_prefix(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = rest
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    let (cow, _, _) = encoding_rs::WINDOWS_1252.decode(raw);
    cow.into_owned()
}

fn decode_pdf_string_bytes(raw: &[u8], cmap: Option<&ToUnicodeMap>) -> String {
    if let Some(rest) = raw.strip_prefix(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = rest
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if let Some(map) = cmap
        && !map.is_empty() {
            return map.decode(raw);
        }
    let (cow, _, _) = encoding_rs::WINDOWS_1252.decode(raw);
    cow.into_owned()
}

fn parse_literal_string(bytes: &[u8], pos: &mut usize) -> Vec<u8> {
    *pos += 1;
    let mut out = Vec::new();
    let mut depth = 1usize;
    while *pos < bytes.len() && depth > 0 {
        let b = bytes[*pos];
        *pos += 1;
        match b {
            b'\\' => {
                if *pos >= bytes.len() {
                    break;
                }
                let esc = bytes[*pos];
                *pos += 1;
                match esc {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0C),
                    b'(' | b')' | b'\\' => out.push(esc),
                    b'\r' => {
                        if *pos < bytes.len() && bytes[*pos] == b'\n' {
                            *pos += 1;
                        }
                    }
                    b'\n' => {}
                    b'0'..=b'7' => {
                        let mut val = esc - b'0';
                        for _ in 0..2 {
                            if *pos < bytes.len() && (b'0'..=b'7').contains(&bytes[*pos]) {
                                val = val.wrapping_mul(8).wrapping_add(bytes[*pos] - b'0');
                                *pos += 1;
                            } else {
                                break;
                            }
                        }
                        out.push(val);
                    }
                    other => out.push(other),
                }
            }
            b'(' => {
                depth += 1;
                out.push(b);
            }
            b')' => {
                depth -= 1;
                if depth > 0 {
                    out.push(b);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Extract a string value (literal `(...)` or hex `<...>`) following `key` in a dict.
fn extract_dict_string(dict: &[u8], key: &str) -> Option<String> {
    let pos = find_key_pos(dict, key.as_bytes())?;
    let rest = trim_leading_ws(&dict[pos + key.len()..]);
    if rest.starts_with(b"(") {
        let mut p = 0;
        let bytes = parse_literal_string(rest, &mut p);
        return Some(decode_pdf_text_string(&bytes));
    }
    if let Some(after) = rest.strip_prefix(b"<")
        && !after.starts_with(b"<") {
            let end = after.iter().position(|&b| b == b'>').unwrap_or(after.len());
            let hex = String::from_utf8_lossy(&after[..end]);
            return Some(decode_pdf_text_string(&decode_hex_bytes(&hex)));
        }
    None
}

/// Extract name -> object ID mappings inside a `/Font << /F1 10 0 R ... >>` or `/XObject << ... >>` dict.
fn extract_name_ref_map(dict: &[u8]) -> HashMap<String, u32> {
    let mut map = HashMap::new();
    let s = String::from_utf8_lossy(dict);
    let clean = s.replace("<<", " << ").replace(">>", " >> ").replace('/', " /");
    let parts: Vec<&str> = clean.split_whitespace().collect();
    let mut i = 0;
    while i + 3 < parts.len() {
        if let Some(name) = parts[i].strip_prefix('/')
            && !name.is_empty() && parts[i + 3] == "R"
                && let (Ok(id), true) = (
                    parts[i + 1].parse::<u32>(),
                    parts[i + 2].bytes().all(|b| b.is_ascii_digit()),
                ) {
                    map.insert(name.to_string(), id);
                    i += 4;
                    continue;
                }
        i += 1;
    }
    map
}

fn parse_resource_dict<'a>(
    objs: &BTreeMap<u32, PdfObj<'a>>,
    owner_dict: &[u8],
    sub_key: &str,
) -> HashMap<String, u32> {
    let res_dict_cow: Option<Cow<'_, [u8]>> = if let Some(inline) = extract_subdict(owner_dict, "/Resources") {
        Some(Cow::Borrowed(inline))
    } else {
        extract_refs_after_key(owner_dict, "/Resources")
            .first()
            .and_then(|id| objs.get(id))
            .map(|o| Cow::Borrowed(o.dict.as_ref()))
    };
    let Some(res_dict) = res_dict_cow else {
        return HashMap::new();
    };
    let sub_dict_cow: Option<Cow<'_, [u8]>> = if let Some(inline) = extract_subdict(&res_dict, sub_key) {
        Some(Cow::Borrowed(inline))
    } else {
        extract_refs_after_key(&res_dict, sub_key)
            .first()
            .and_then(|id| objs.get(id))
            .map(|o| Cow::Borrowed(o.dict.as_ref()))
    };
    let Some(sub_dict) = sub_dict_cow else {
        return HashMap::new();
    };
    extract_name_ref_map(&sub_dict)
}

#[derive(Debug, Clone)]
enum TextItem {
    Bytes(Vec<u8>),
    Space,
}

/// Extracts lines of text and whether non-text drawing/image operators appear in a content stream.
fn extract_stream_text(
    stream: &[u8],
    objs: &BTreeMap<u32, PdfObj<'_>>,
    font_cmaps: &HashMap<String, Option<Arc<ToUnicodeMap>>>,
    fallback_cmap: Option<&ToUnicodeMap>,
    xobjects: &HashMap<String, u32>,
    cmap_cache: &HashMap<u32, Arc<ToUnicodeMap>>,
    form_depth: usize,
) -> (Vec<String>, bool) {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut has_ink_ops = false;
    let mut in_text = false;
    let mut pending: Vec<TextItem> = Vec::new();
    let mut last_y: Option<f64> = None;
    let mut nums: Vec<f64> = Vec::new();
    let mut last_name: Option<String> = None;
    let mut active_cmap: Option<&ToUnicodeMap> = fallback_cmap;
    let mut i = 0usize;

    let flush_line = |lines: &mut Vec<String>, current: &mut String| {
        let trimmed = current.trim().to_string();
        if !trimmed.is_empty() {
            lines.push(trimmed);
        }
        current.clear();
    };

    let flush_pending = |pending: &mut Vec<TextItem>, current: &mut String, cmap: Option<&ToUnicodeMap>| {
        for item in pending.drain(..) {
            match item {
                TextItem::Space => {
                    if !current.ends_with(' ') && !current.is_empty() {
                        current.push(' ');
                    }
                }
                TextItem::Bytes(raw) => {
                    current.push_str(&decode_pdf_string_bytes(&raw, cmap));
                }
            }
        }
    };

    while i < stream.len() {
        let b = stream[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'%' {
            while i < stream.len() && stream[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'(' {
            let s = parse_literal_string(stream, &mut i);
            if in_text {
                pending.push(TextItem::Bytes(s));
            }
            continue;
        }
        if b == b'<' {
            if i + 1 < stream.len() && stream[i + 1] == b'<' {
                i += 2;
                continue;
            }
            i += 1;
            let start = i;
            while i < stream.len() && stream[i] != b'>' {
                i += 1;
            }
            let hex = String::from_utf8_lossy(&stream[start..i]);
            if i < stream.len() {
                i += 1;
            }
            if in_text {
                pending.push(TextItem::Bytes(decode_hex_bytes(&hex)));
            }
            continue;
        }
        if b == b'[' {
            i += 1;
            while i < stream.len() && stream[i] != b']' {
                if stream[i].is_ascii_whitespace() {
                    i += 1;
                } else if stream[i] == b'(' {
                    let s = parse_literal_string(stream, &mut i);
                    if in_text {
                        pending.push(TextItem::Bytes(s));
                    }
                } else if stream[i] == b'<' {
                    i += 1;
                    let start = i;
                    while i < stream.len() && stream[i] != b'>' {
                        i += 1;
                    }
                    let hex = String::from_utf8_lossy(&stream[start..i]);
                    if i < stream.len() {
                        i += 1;
                    }
                    if in_text {
                        pending.push(TextItem::Bytes(decode_hex_bytes(&hex)));
                    }
                } else if stream[i] == b'-' || stream[i].is_ascii_digit() || stream[i] == b'.' {
                    let start = i;
                    i += 1;
                    while i < stream.len()
                        && (stream[i].is_ascii_digit() || stream[i] == b'.')
                    {
                        i += 1;
                    }
                    if in_text
                        && let Ok(kern) = std::str::from_utf8(&stream[start..i])
                            .unwrap_or("")
                            .parse::<f64>()
                            && kern <= -120.0 {
                                pending.push(TextItem::Space);
                            }
                } else {
                    i += 1;
                }
            }
            if i < stream.len() {
                i += 1;
            }
            continue;
        }
        if b == b'/' {
            i += 1;
            let start = i;
            while i < stream.len()
                && !stream[i].is_ascii_whitespace()
                && !matches!(stream[i], b'/' | b'<' | b'>' | b'[' | b']' | b'(' | b')')
            {
                i += 1;
            }
            last_name = Some(String::from_utf8_lossy(&stream[start..i]).into_owned());
            continue;
        }
        if b == b'>' || b == b']' {
            i += 1;
            continue;
        }
        if b == b'-' || b == b'+' || b.is_ascii_digit() || b == b'.' {
            let start = i;
            i += 1;
            while i < stream.len() && (stream[i].is_ascii_digit() || stream[i] == b'.') {
                i += 1;
            }
            if let Ok(v) = std::str::from_utf8(&stream[start..i])
                .unwrap_or("")
                .parse::<f64>()
            {
                nums.push(v);
                if nums.len() > 16 {
                    nums.remove(0);
                }
            }
            continue;
        }
        let start = i;
        while i < stream.len()
            && !stream[i].is_ascii_whitespace()
            && !matches!(stream[i], b'<' | b'>' | b'[' | b']' | b'(' | b')' | b'/')
        {
            i += 1;
        }
        let op = &stream[start..i];
        match op {
            b"BT" => {
                in_text = true;
                pending.clear();
                nums.clear();
            }
            b"ET" => {
                flush_line(&mut lines, &mut current);
                in_text = false;
                pending.clear();
                nums.clear();
                last_y = None;
            }
            b"Tf" => {
                if let Some(name) = last_name.as_deref() {
                    if let Some(entry) = font_cmaps.get(name) {
                        active_cmap = entry.as_deref();
                    } else {
                        active_cmap = fallback_cmap;
                    }
                }
                nums.clear();
            }
            b"Tj" | b"TJ" => {
                if in_text {
                    flush_pending(&mut pending, &mut current, active_cmap);
                }
                nums.clear();
            }
            b"'" | b"\"" => {
                if in_text {
                    flush_line(&mut lines, &mut current);
                    flush_pending(&mut pending, &mut current, active_cmap);
                }
                nums.clear();
            }
            b"T*" => {
                if in_text {
                    flush_line(&mut lines, &mut current);
                }
                nums.clear();
            }
            b"Td" | b"TD" => {
                if in_text && nums.len() >= 2 {
                    let dy = nums[nums.len() - 1];
                    if dy.abs() > 1.0 {
                        flush_line(&mut lines, &mut current);
                    } else if nums[nums.len() - 2] > 1.5 && !current.is_empty() && !current.ends_with(' ') {
                        current.push(' ');
                    }
                }
                nums.clear();
            }
            b"Tm" => {
                if in_text && nums.len() >= 6 {
                    let y = nums[nums.len() - 1];
                    if let Some(prev_y) = last_y
                        && (y - prev_y).abs() > 1.0 {
                            flush_line(&mut lines, &mut current);
                        }
                    last_y = Some(y);
                }
                nums.clear();
            }
            b"Do" => {
                if !in_text {
                    let mut handled_form = false;
                    if form_depth < MAX_FORM_DEPTH
                        && let Some(xname) = last_name.as_deref()
                            && let Some(&xobj_id) = xobjects.get(xname)
                                && let Some(xobj) = objs.get(&xobj_id)
                                    && find_subslice(&xobj.dict, b"/Form").is_some()
                                        && find_subslice(&xobj.dict, b"/Image").is_none()
                                    {
                                        handled_form = true;
                                        if let Some(decoded) = decode_stream(xobj) {
                                            let child_fonts = build_font_cmaps(
                                                objs,
                                                &parse_resource_dict(objs, &xobj.dict, "/Font"),
                                                cmap_cache,
                                            );
                                            let merged_fonts = if child_fonts.is_empty() {
                                                font_cmaps
                                            } else {
                                                &child_fonts
                                            };
                                            let child_xobjs = parse_resource_dict(objs, &xobj.dict, "/XObject");
                                            let (child_lines, child_ink) = extract_stream_text(
                                                &decoded,
                                                objs,
                                                merged_fonts,
                                                fallback_cmap,
                                                &child_xobjs,
                                                cmap_cache,
                                                form_depth + 1,
                                            );
                                            if child_ink {
                                                has_ink_ops = true;
                                            }
                                            if !child_lines.is_empty() {
                                                flush_line(&mut lines, &mut current);
                                                lines.extend(child_lines);
                                            }
                                        }
                                    }
                    if !handled_form {
                        has_ink_ops = true;
                    }
                }
                nums.clear();
            }
            b"re" | b"f" | b"f*" | b"F" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => {
                if !in_text {
                    has_ink_ops = true;
                }
                nums.clear();
            }
            _ => {
                nums.clear();
            }
        }
    }
    flush_line(&mut lines, &mut current);
    (lines, has_ink_ops)
}

fn build_font_cmaps(
    objs: &BTreeMap<u32, PdfObj<'_>>,
    font_refs: &HashMap<String, u32>,
    cmap_cache: &HashMap<u32, Arc<ToUnicodeMap>>,
) -> HashMap<String, Option<Arc<ToUnicodeMap>>> {
    let mut out = HashMap::with_capacity(font_refs.len());
    for (name, &font_id) in font_refs {
        let cmap = objs.get(&font_id).and_then(|font_obj| {
            let tu_id = extract_refs_after_key(&font_obj.dict, "/ToUnicode")
                .first()
                .copied()?;
            cmap_cache.get(&tu_id).cloned()
        });
        out.insert(name.clone(), cmap);
    }
    out
}

fn find_catalog_id(data: &[u8], objs: &BTreeMap<u32, PdfObj<'_>>) -> Option<u32> {
    // Prefer `/Root N G R` from the last trailer / XRef stream.
    let tail = &data[data.len().saturating_sub(65536)..];
    if let Some(pos) = rfind_subslice(tail, b"/Root") {
        let refs = extract_refs_after_key(&tail[pos..], "/Root");
        if let Some(&id) = refs.first()
            && objs.contains_key(&id) {
                return Some(id);
            }
    }
    objs.iter()
        .find(|(_, o)| dict_has_type(&o.dict, "Catalog"))
        .map(|(&id, _)| id)
}

fn collect_page_order(
    objs: &BTreeMap<u32, PdfObj<'_>>,
    catalog_id: Option<u32>,
) -> (Vec<u32>, HashMap<u32, u32>) {
    let root_pages = catalog_id
        .and_then(|cid| objs.get(&cid))
        .and_then(|cat| extract_refs_after_key(&cat.dict, "/Pages").first().copied())
        .or_else(|| {
            objs.iter()
                .find(|(_, o)| {
                    dict_has_type(&o.dict, "Pages") && find_subslice(&o.dict, b"/Parent").is_none()
                })
                .map(|(&id, _)| id)
        });

    let mut order = Vec::new();
    let mut visited = HashSet::new();
    let mut parent_map = HashMap::new();

    fn walk(
        id: u32,
        objs: &BTreeMap<u32, PdfObj<'_>>,
        visited: &mut HashSet<u32>,
        out: &mut Vec<u32>,
        parent_map: &mut HashMap<u32, u32>,
    ) {
        if !visited.insert(id) {
            return;
        }
        let Some(obj) = objs.get(&id) else {
            return;
        };
        if dict_has_type(&obj.dict, "Pages") || find_subslice(&obj.dict, b"/Kids").is_some() {
            for kid in resolve_ref_list(objs, &obj.dict, "/Kids") {
                parent_map.insert(kid, id);
                walk(kid, objs, visited, out, parent_map);
            }
        } else if dict_has_type(&obj.dict, "Page") {
            out.push(id);
        }
    }

    if let Some(root_id) = root_pages {
        walk(root_id, objs, &mut visited, &mut order, &mut parent_map);
    }
    if order.is_empty() {
        for (&id, obj) in objs {
            if dict_has_type(&obj.dict, "Page") {
                order.push(id);
            }
        }
    }
    (order, parent_map)
}

/// Extract inherited `/Resources` font/xobject maps walking from a page up to its `/Pages` ancestors.
fn collect_page_resources(
    objs: &BTreeMap<u32, PdfObj<'_>>,
    page_id: u32,
    parent_map: &HashMap<u32, u32>,
    sub_key: &str,
) -> HashMap<String, u32> {
    let mut merged = HashMap::new();
    let mut chain = Vec::new();
    let mut cur = Some(page_id);
    let mut guard = 0;
    while let Some(id) = cur {
        if guard > 32 {
            break;
        }
        chain.push(id);
        cur = parent_map.get(&id).copied();
        guard += 1;
    }
    // Apply ancestors first so page-level bindings override inherited ones.
    for id in chain.into_iter().rev() {
        if let Some(obj) = objs.get(&id) {
            merged.extend(parse_resource_dict(objs, &obj.dict, sub_key));
        }
    }
    merged
}

/// Extract top-level `/Outlines` chapter bookmarks mapped to 1-based page numbers.
fn extract_outline_bookmarks(
    objs: &BTreeMap<u32, PdfObj<'_>>,
    catalog_id: Option<u32>,
    page_ids: &[u32],
) -> HashMap<usize, String> {
    let mut out = HashMap::new();
    let Some(cat) = catalog_id.and_then(|id| objs.get(&id)) else {
        return out;
    };
    let Some(&outlines_id) = extract_refs_after_key(&cat.dict, "/Outlines").first() else {
        return out;
    };
    let Some(outlines_obj) = objs.get(&outlines_id) else {
        return out;
    };
    let page_index: HashMap<u32, usize> = page_ids
        .iter()
        .enumerate()
        .map(|(idx, &id)| (id, idx + 1))
        .collect();

    let mut cur = extract_refs_after_key(&outlines_obj.dict, "/First").first().copied();
    let mut seen = HashSet::new();
    while let Some(item_id) = cur {
        if !seen.insert(item_id) || seen.len() > 2000 {
            break;
        }
        let Some(item) = objs.get(&item_id) else {
            break;
        };
        let title = extract_dict_string(&item.dict, "/Title")
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|s| !s.is_empty());

        let dest_page = resolve_dest_page(objs, &item.dict, &page_index);
        if let (Some(t), Some(page_num)) = (title, dest_page) {
            out.entry(page_num).or_insert(t);
        }
        cur = extract_refs_after_key(&item.dict, "/Next").first().copied();
    }
    out
}

fn resolve_dest_page(
    objs: &BTreeMap<u32, PdfObj<'_>>,
    item_dict: &[u8],
    page_index: &HashMap<u32, usize>,
) -> Option<usize> {
    if let Some(&page_id) = extract_refs_after_key(item_dict, "/Dest").first() {
        if let Some(&p) = page_index.get(&page_id) {
            return Some(p);
        }
        // Indirect destination array.
        if let Some(dest_obj) = objs.get(&page_id)
            && let Some(&inner_id) = parse_obj_refs(&dest_obj.dict).first()
                && let Some(&p) = page_index.get(&inner_id) {
                    return Some(p);
                }
    }
    if let Some(action_id) = extract_refs_after_key(item_dict, "/A").first()
        && let Some(action_obj) = objs.get(action_id)
            && let Some(&d_id) = extract_refs_after_key(&action_obj.dict, "/D").first() {
                if let Some(&p) = page_index.get(&d_id) {
                    return Some(p);
                }
                if let Some(dest_obj) = objs.get(&d_id)
                    && let Some(&inner_id) = parse_obj_refs(&dest_obj.dict).first()
                        && let Some(&p) = page_index.get(&inner_id) {
                            return Some(p);
                        }
            }
    if let Some(action_dict) = extract_subdict(item_dict, "/A")
        && let Some(&d_id) = extract_refs_after_key(action_dict, "/D").first() {
            if let Some(&p) = page_index.get(&d_id) {
                return Some(p);
            }
            if let Some(dest_obj) = objs.get(&d_id)
                && let Some(&inner_id) = parse_obj_refs(&dest_obj.dict).first()
                    && let Some(&p) = page_index.get(&inner_id) {
                        return Some(p);
                    }
        }
    None
}

fn extract_info_metadata(data: &[u8], objs: &BTreeMap<u32, PdfObj<'_>>) -> (Option<String>, Vec<String>) {
    let tail = &data[data.len().saturating_sub(65536)..];
    let info_id = rfind_subslice(tail, b"/Info")
        .and_then(|pos| extract_refs_after_key(&tail[pos..], "/Info").first().copied())
        .or_else(|| {
            objs.iter()
                .find(|(_, o)| find_key_pos(&o.dict, b"/Title").is_some() && find_key_pos(&o.dict, b"/Author").is_some())
                .map(|(&id, _)| id)
        });
    let Some(info_obj) = info_id.and_then(|id| objs.get(&id)) else {
        return (None, Vec::new());
    };
    let title = extract_dict_string(&info_obj.dict, "/Title")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let authors = extract_dict_string(&info_obj.dict, "/Author")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .into_iter()
        .collect();
    (title, authors)
}

fn pdf_notation(text: &str) -> bool {
    if PDF_SYMBOL_RE.is_match(text) {
        return true;
    }
    if text.contains('+') || text.contains('−') || text.contains('×') || text.contains('÷') {
        return PDF_INFIX_RE.is_match(text);
    }
    false
}

/// Parses a PDF byte slice into a canonical [`Document`].
///
/// If `ocr_hook` is `Some`, scanned or sparse pages are passed to the hook.
/// Otherwise those pages are marked [`CoverageStatus::Unresolved`] with a warning block.
pub fn parse_pdf_bytes(
    bytes: &[u8],
    source_name: &str,
    ocr_hook: Option<&dyn OcrHook>,
) -> Result<Document> {
    if !bytes.starts_with(b"%PDF-") {
        return Err(FormatError::InvalidFormat(format!(
            "`{source_name}` is not a PDF (missing %PDF- header)"
        )));
    }
    let mut objs = parse_top_level_objects(bytes);

    let has_encrypt = {
        let tail = &bytes[bytes.len().saturating_sub(65536)..];
        let trailer_enc = find_subslice(tail, b"/Encrypt ").is_some()
            || find_subslice(tail, b"/Encrypt<<").is_some()
            || find_subslice(tail, b"/Encrypt/").is_some();
        trailer_enc
            || objs.values().any(|o| {
                let d = &o.dict;
                (dict_has_type(d, "XRef") || find_subslice(d, b"/Root").is_some())
                    && (find_subslice(d, b"/Encrypt ").is_some()
                        || find_subslice(d, b"/Encrypt<<").is_some())
            })
    };
    if has_encrypt {
        return Err(FormatError::EncryptedOrDrm(format!(
            "PDF `{source_name}` is encrypted or password-protected"
        )));
    }

    // Expand PDF 1.5+ compressed object streams so /Page, /Pages, /Outlines, /Font are visible.
    expand_object_streams(&mut objs);

    // Pre-parse ToUnicode CMap streams referenced by `/ToUnicode` keys (avoids decoding unrelated images).
    let mut tounicode_ids = HashSet::new();
    for obj in objs.values() {
        for r in extract_refs_after_key(&obj.dict, "/ToUnicode") {
            tounicode_ids.insert(r);
        }
    }
    let mut cmap_cache: HashMap<u32, Arc<ToUnicodeMap>> = HashMap::new();
    for tu_id in tounicode_ids {
        if let Some(obj) = objs.get(&tu_id)
            && let Some(decoded) = decode_stream(obj)
                && (find_subslice(&decoded, b"beginbfchar").is_some()
                    || find_subslice(&decoded, b"beginbfrange").is_some())
                {
                    let parsed = parse_tounicode_cmap(&decoded);
                    if !parsed.is_empty() {
                        cmap_cache.insert(tu_id, Arc::new(parsed));
                    }
                }
    }

    let catalog_id = find_catalog_id(bytes, &objs);
    let (page_ids, parent_map) = collect_page_order(&objs, catalog_id);
    if page_ids.is_empty() {
        return Err(FormatError::InvalidFormat(format!(
            "PDF `{source_name}` contains no readable /Page objects"
        )));
    }

    let outline_bookmarks = extract_outline_bookmarks(&objs, catalog_id, &page_ids);
    let (info_title, info_authors) = extract_info_metadata(bytes, &objs);

    let mut inventory = Vec::with_capacity(page_ids.len());
    let mut notices = Vec::new();
    let mut blocks = Vec::new();
    let mut chapters = Vec::new();
    let mut chapter_title = "Opening".to_string();
    let mut chapter_start_page = 0usize;
    let mut continuation = false;
    let mut used_ocr_pages = Vec::new();

    for (page_idx, &page_id) in page_ids.iter().enumerate() {
        let page_num = page_idx + 1;
        let obj = &objs[&page_id];
        let content_refs = resolve_ref_list(&objs, &obj.dict, "/Contents");
        let font_refs = collect_page_resources(&objs, page_id, &parent_map, "/Font");
        let xobject_refs = collect_page_resources(&objs, page_id, &parent_map, "/XObject");
        let font_cmaps = build_font_cmaps(&objs, &font_refs, &cmap_cache);

        let mut page_lines: Vec<OcrRegion> = Vec::new();
        let mut has_ink = xobject_refs.values().any(|xid| {
            objs.get(xid)
                .is_some_and(|xo| find_subslice(&xo.dict, b"/Image").is_some())
        });

        for cref in content_refs {
            if let Some(cobj) = objs.get(&cref)
                && let Some(decoded) = decode_stream(cobj) {
                    let (mut lns, ink) = extract_stream_text(
                        &decoded,
                        &objs,
                        &font_cmaps,
                        None,
                        &xobject_refs,
                        &cmap_cache,
                        0,
                    );
                    if ink {
                        has_ink = true;
                    }
                    page_lines.extend(lns.drain(..).map(|t| OcrRegion {
                        text: t,
                        bbox: None,
                        confidence: None,
                    }));
                }
        }

        let char_count: usize = page_lines.iter().map(|r| r.text.chars().count()).sum();
        let only_page_num =
            !page_lines.is_empty() && page_lines.iter().all(|r| PAGE_NUMBER_RE.is_match(&r.text));
        let is_empty = page_lines.is_empty();
        let is_sparse = !is_empty && (only_page_num || (char_count < SPARSE_CHAR_THRESHOLD && has_ink));

        let (status, reason) = if is_empty && !has_ink {
            (CoverageStatus::Blank, String::new())
        } else if is_empty || is_sparse {
            if let Some(hook) = ocr_hook {
                match hook.recognize_page(page_num, bytes) {
                    Ok(regions) if !regions.is_empty() => {
                        page_lines = regions;
                        used_ocr_pages.push(page_num);
                        (CoverageStatus::Readable, "OCR".to_string())
                    }
                    Ok(_) => (
                        CoverageStatus::Unresolved,
                        if is_sparse {
                            "Sparse text".to_string()
                        } else {
                            "No readable text".to_string()
                        },
                    ),
                    Err(e) => (CoverageStatus::Unresolved, format!("OCR failed: {e}")),
                }
            } else {
                (
                    CoverageStatus::Unresolved,
                    if is_sparse {
                        "Sparse text".to_string()
                    } else {
                        "No readable text".to_string()
                    },
                )
            }
        } else {
            (CoverageStatus::Readable, String::new())
        };

        inventory.push(SourceItem::new(format!("page {page_num}"), status, reason.clone()));

        if status == CoverageStatus::Blank {
            continue;
        }

        // Split chapters at PDF /Outlines bookmarks first, falling back to heading heuristic.
        if let Some(bm_title) = outline_bookmarks.get(&page_num) {
            if !blocks.is_empty() {
                chapters.push(build_pdf_chapter(
                    &chapter_title,
                    chapter_start_page,
                    page_idx,
                    std::mem::take(&mut blocks),
                ));
            }
            chapter_title = bm_title.clone();
            chapter_start_page = page_idx;
        } else if let Some(first) = page_lines.first()
            && HEADING_RE.is_match(&first.text) && first.text.len() < 100 && !blocks.is_empty() {
                chapters.push(build_pdf_chapter(
                    &chapter_title,
                    chapter_start_page,
                    page_idx,
                    std::mem::take(&mut blocks),
                ));
                chapter_title = first.text.clone();
                chapter_start_page = page_idx;
            }

        if status == CoverageStatus::Unresolved {
            continuation = false;
            let loc = format!("page {page_num}");
            let warn_reason = if is_sparse {
                "Sparse text. Check for missing content."
            } else {
                "No readable text. Check the original PDF or attach an OCR hook."
            };
            let msg = if is_sparse {
                format!("Warning. Check the original {loc}.")
            } else {
                format!("Warning. The content on {loc} could not be read.")
            };
            let mut wb = Block::new(format!("pdf:{page_num}:gap"), BlockKind::Figure, loc.clone(), msg);
            wb.warning = warn_reason.to_string();
            wb.separator = "\n\n".to_string();
            notices.push(format!("{loc}: {warn_reason}"));
            blocks.push(wb);
        }

        for (n, region) in page_lines.into_iter().enumerate() {
            let text = region.text;
            let score = region.confidence;
            let mut warning = if score.is_some_and(|s| s < 0.8) {
                "Low OCR confidence".to_string()
            } else {
                String::new()
            };
            let kind = if continuation || pdf_notation(&text) {
                warning = "Unverified PDF notation".to_string();
                BlockKind::Equation
            } else if PDF_CAPTION_RE.is_match(&text) {
                BlockKind::Caption
            } else if PDF_NOTE_RE.is_match(&text) {
                BlockKind::Note
            } else if text == chapter_title {
                BlockKind::Heading
            } else {
                BlockKind::Paragraph
            };
            continuation = kind == BlockKind::Equation
                && text.ends_with(['+', '-', '−', '=', '×', '/']);
            let loc = format!("page {page_num}, region {}", n + 1);
            let mut b = Block::new(format!("pdf:{page_num}:{}", n + 1), kind, loc.clone(), text);
            b.warning = warning.clone();
            b.separator = if n > 0 { "\n".to_string() } else { "\n\n".to_string() };
            b.confidence = score;
            b.bbox = region.bbox;
            if !warning.is_empty() {
                notices.push(format!("{loc}: {warning}"));
            }
            blocks.push(b);
        }
    }

    if !blocks.is_empty() {
        chapters.push(build_pdf_chapter(
            &chapter_title,
            chapter_start_page,
            page_ids.len(),
            blocks,
        ));
    }

    if !used_ocr_pages.is_empty() {
        let list = used_ocr_pages
            .iter()
            .take(20)
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        notices.insert(
            0,
            format!("OCR hook ran on pages {list}. Check reading order before narration."),
        );
    }

    let fallback_title = Path::new(source_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .to_string();
    let title = info_title.unwrap_or(fallback_title);
    let mut doc = Document::new(title, "PDF", chapters);
    doc.authors = info_authors;
    doc.inventory = inventory;
    doc.notices = notices;
    Ok(doc)
}

fn build_pdf_chapter(title: &str, start_page: usize, end_page: usize, blocks: Vec<Block>) -> Chapter {
    let ch_title = if title != "Opening" {
        title.to_string()
    } else {
        format!("Pages {}–{end_page}", start_page + 1)
    };
    let raw_ch = Chapter::from_blocks(ch_title.clone(), blocks.clone());
    // Join hyphenated wraps like `hy-\nphen` and single linebreaks inside paragraphs.
    let dehyp = raw_ch.text.replace("-\n", "");
    let mut normalized = String::with_capacity(dehyp.len());
    let mut prev = '\n';
    let mut iter = dehyp.chars().peekable();
    while let Some(c) = iter.next() {
        if c == '\n' {
            let next = iter.peek().copied().unwrap_or('\n');
            if prev != '\n' && next != '\n' {
                normalized.push(' ');
                prev = ' ';
                continue;
            }
        }
        normalized.push(c);
        prev = c;
    }
    Chapter::from_text_and_blocks(ch_title, normalized, blocks)
}

/// Parses a PDF file from disk.
pub fn parse_pdf_file(path: &Path, ocr_hook: Option<&dyn OcrHook>) -> Result<Document> {
    let bytes = std::fs::read(path)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("book.pdf");
    parse_pdf_bytes(&bytes, name, ocr_hook)
}
