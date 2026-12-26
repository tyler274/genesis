//! Pure-Rust AZW3/MOBI/PalmDB header and record/compression parser.
//!
//! Supports uncompressed (compression=1), PalmDOC LZ77 (compression=2), and
//! HUFF/CDIC (compression=17480) records, plus MOBI/EXTH metadata extraction.
//! Returns clean structured errors for DRM (`encryption_type != 0`).

use std::collections::HashMap;
use std::path::Path;

use crate::error::{FormatError, Result};
use crate::ir::Document;
use crate::markup::{DomNode, Element, MarkupInput, collect_notices, markup_to_chapters, parse_markup};

const PALMDB_HEADER_LEN: usize = 78;
const MAX_DECOMPRESSED_TEXT: usize = 128 * 1024 * 1024;
const MAX_HUFF_DEPTH: usize = 64;
const MAX_HUFF_RECORD_LEN: usize = 4 * 1024 * 1024;
const MAX_HUFF_RECORDS: usize = 256;

#[derive(Debug, Clone)]
enum HuffDictEntry {
    Compressed(Vec<u8>),
    InProgress,
    Final(Vec<u8>),
}

/// Pure-Rust Mobipocket/KF8 HUFF/CDIC (compression type 17480) decoder.
#[derive(Debug)]
struct HuffCdicReader {
    dict1: [(u8, bool, u32); 256],
    mincode: [u32; 33],
    maxcode: [u32; 33],
    dictionary: Vec<HuffDictEntry>,
}

fn read_u64_be_padded(data: &[u8], pos: usize) -> u64 {
    let mut buf = [0u8; 8];
    if pos < data.len() {
        let avail = (data.len() - pos).min(8);
        buf[..avail].copy_from_slice(&data[pos..pos + avail]);
    }
    u64::from_be_bytes(buf)
}

impl HuffCdicReader {
    fn from_records(huff_records: &[&[u8]]) -> Result<Self> {
        let huff = huff_records
            .first()
            .copied()
            .ok_or_else(|| FormatError::InvalidFormat("missing HUFF record".into()))?;
        let mut reader = Self::load_huff(huff)?;
        for cdic in &huff_records[1..] {
            reader.load_cdic(cdic)?;
        }
        Ok(reader)
    }

    fn load_huff(huff: &[u8]) -> Result<Self> {
        if huff.len() < 16 || &huff[0..8] != b"HUFF\x00\x00\x00\x18" {
            return Err(FormatError::InvalidFormat("invalid HUFF header".into()));
        }
        let off1 = read_u32_be(huff, 8)
            .ok_or_else(|| FormatError::InvalidFormat("missing HUFF dict1 offset".into()))?
            as usize;
        let off2 = read_u32_be(huff, 12)
            .ok_or_else(|| FormatError::InvalidFormat("missing HUFF dict2 offset".into()))?
            as usize;
        if off1.saturating_add(256 * 4) > huff.len() {
            return Err(FormatError::InvalidFormat(
                "HUFF dict1 table truncated".into(),
            ));
        }
        if off2.saturating_add(64 * 4) > huff.len() {
            return Err(FormatError::InvalidFormat(
                "HUFF dict2 table truncated".into(),
            ));
        }

        let mut dict1 = [(1u8, true, 0u32); 256];
        for (i, slot) in dict1.iter_mut().enumerate() {
            let v = read_u32_be(huff, off1 + i * 4)
                .ok_or_else(|| FormatError::InvalidFormat("truncated HUFF dict1 entry".into()))?;
            let codelen = (v & 0x1F) as u8;
            let term = (v & 0x80) != 0;
            let maxcode_raw = v >> 8;
            if codelen == 0 || codelen > 32 {
                return Err(FormatError::InvalidFormat(format!(
                    "invalid HUFF dict1 codelen {codelen}"
                )));
            }
            if codelen <= 8 && !term {
                return Err(FormatError::InvalidFormat(format!(
                    "invalid non-terminal HUFF dict1 codelen {codelen}"
                )));
            }
            let shift = 32 - u32::from(codelen);
            let maxcode = ((u64::from(maxcode_raw) + 1) << shift).saturating_sub(1) as u32;
            *slot = (codelen, term, maxcode);
        }

        let mut mincode = [0u32; 33];
        let mut maxcode = [0u32; 33];
        for codelen in 1..=32usize {
            let raw_min = read_u32_be(huff, off2 + (codelen - 1) * 8)
                .ok_or_else(|| FormatError::InvalidFormat("truncated HUFF dict2 mincode".into()))?;
            let raw_max = read_u32_be(huff, off2 + (codelen - 1) * 8 + 4)
                .ok_or_else(|| FormatError::InvalidFormat("truncated HUFF dict2 maxcode".into()))?;
            let shift = 32 - codelen as u32;
            mincode[codelen] = (u64::from(raw_min) << shift) as u32;
            maxcode[codelen] = ((u64::from(raw_max) + 1) << shift).saturating_sub(1) as u32;
        }

        Ok(Self {
            dict1,
            mincode,
            maxcode,
            dictionary: Vec::new(),
        })
    }

    fn load_cdic(&mut self, cdic: &[u8]) -> Result<()> {
        if cdic.len() < 16 || &cdic[0..8] != b"CDIC\x00\x00\x00\x10" {
            return Err(FormatError::InvalidFormat("invalid CDIC header".into()));
        }
        let phrases = read_u32_be(cdic, 8)
            .ok_or_else(|| FormatError::InvalidFormat("missing CDIC phrase count".into()))?
            as usize;
        let bits = read_u32_be(cdic, 12)
            .ok_or_else(|| FormatError::InvalidFormat("missing CDIC bits".into()))?;
        if bits > 24 {
            return Err(FormatError::InvalidFormat(format!(
                "CDIC bits value {bits} exceeds safety limit"
            )));
        }
        let n = (1usize << bits).min(phrases.saturating_sub(self.dictionary.len()));
        let table_end = 16usize.saturating_add(n.saturating_mul(2));
        if table_end > cdic.len() {
            return Err(FormatError::InvalidFormat(
                "CDIC offset table truncated".into(),
            ));
        }

        self.dictionary.reserve(n);
        for i in 0..n {
            let off = read_u16_be(cdic, 16 + i * 2)
                .ok_or_else(|| FormatError::InvalidFormat("truncated CDIC offset entry".into()))?
                as usize;
            let len_pos = 16usize.saturating_add(off);
            let blen = read_u16_be(cdic, len_pos)
                .ok_or_else(|| FormatError::InvalidFormat("CDIC slice offset out of bounds".into()))?;
            let slice_len = usize::from(blen & 0x7FFF);
            let is_final = (blen & 0x8000) != 0;
            let start = len_pos.saturating_add(2);
            let end = start.saturating_add(slice_len);
            if end > cdic.len() {
                return Err(FormatError::InvalidFormat(
                    "CDIC slice data truncated".into(),
                ));
            }
            let bytes = cdic[start..end].to_vec();
            self.dictionary.push(if is_final {
                HuffDictEntry::Final(bytes)
            } else {
                HuffDictEntry::Compressed(bytes)
            });
        }
        Ok(())
    }

    fn unpack(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(data.len().saturating_mul(2).min(16384));
        self.unpack_inner(data, 0, &mut out, MAX_HUFF_RECORD_LEN)?;
        Ok(out)
    }

    fn unpack_inner(
        &mut self,
        data: &[u8],
        depth: usize,
        out: &mut Vec<u8>,
        max_out: usize,
    ) -> Result<()> {
        if depth > MAX_HUFF_DEPTH {
            return Err(FormatError::InvalidFormat(
                "HUFF/CDIC recursion depth limit exceeded".into(),
            ));
        }
        let mut bitsleft: i64 = (data.len() as i64).saturating_mul(8);
        let mut pos = 0usize;
        let mut x = read_u64_be_padded(data, pos);
        let mut n: i32 = 32;

        loop {
            if n <= 0 {
                pos = pos.saturating_add(4);
                x = read_u64_be_padded(data, pos);
                n += 32;
            }
            let code = ((x >> (n as u32)) & 0xFFFF_FFFF) as u32;
            let (mut codelen, term, mut maxcode) = self.dict1[(code >> 24) as usize];
            if !term {
                while (codelen as usize) < 32 && code < self.mincode[codelen as usize] {
                    codelen += 1;
                }
                maxcode = self.maxcode[codelen as usize];
            }

            n -= i32::from(codelen);
            bitsleft -= i64::from(codelen);
            if bitsleft < 0 {
                break;
            }

            let shift = 32 - u32::from(codelen);
            let r = (maxcode.wrapping_sub(code) >> shift) as usize;
            let dict_len = self.dictionary.len();
            let entry = self
                .dictionary
                .get_mut(r)
                .ok_or_else(|| FormatError::InvalidFormat(format!(
                    "HUFF/CDIC dictionary index {r} out of bounds (len={dict_len})"
                )))?;

            match entry {
                HuffDictEntry::Final(bytes) => {
                    if out.len().saturating_add(bytes.len()) > max_out {
                        return Err(FormatError::InvalidFormat(
                            "HUFF/CDIC decompressed slice exceeds safety limit".into(),
                        ));
                    }
                    out.extend_from_slice(bytes);
                }
                HuffDictEntry::InProgress => {
                    return Err(FormatError::InvalidFormat(format!(
                        "HUFF/CDIC dictionary cycle detected at index {r}"
                    )));
                }
                HuffDictEntry::Compressed(_) => {
                    let old = std::mem::replace(entry, HuffDictEntry::InProgress);
                    let HuffDictEntry::Compressed(slice_bytes) = old else {
                        unreachable!()
                    };
                    let mut expanded = Vec::new();
                    self.unpack_inner(&slice_bytes, depth + 1, &mut expanded, max_out)?;
                    if out.len().saturating_add(expanded.len()) > max_out {
                        self.dictionary[r] = HuffDictEntry::Final(expanded);
                        return Err(FormatError::InvalidFormat(
                            "HUFF/CDIC decompressed slice exceeds safety limit".into(),
                        ));
                    }
                    out.extend_from_slice(&expanded);
                    self.dictionary[r] = HuffDictEntry::Final(expanded);
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct PalmDbHeader {
    pub name: String,
    pub ident: [u8; 8],
    pub num_records: u16,
    pub record_offsets: Vec<usize>,
}

fn read_u16_be(data: &[u8], offset: usize) -> Option<u16> {
    let slice = data.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32_be(data: &[u8], offset: usize) -> Option<u32> {
    let slice = data.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Parses the PalmDB header and validates record offsets against `data.len()`.
pub fn parse_palmdb_header(data: &[u8]) -> Result<PalmDbHeader> {
    if data.len() < PALMDB_HEADER_LEN {
        return Err(FormatError::InvalidFormat(
            "PalmDB header truncated (< 78 bytes)".into(),
        ));
    }
    let name_bytes = &data[0..32];
    let name_end = name_bytes.iter().position(|&b| b == 0).unwrap_or(32);
    let name = String::from_utf8_lossy(&name_bytes[..name_end]).into_owned();
    let mut ident = [0u8; 8];
    ident.copy_from_slice(&data[60..68]);
    let num_records = read_u16_be(data, 76)
        .ok_or_else(|| FormatError::InvalidFormat("missing PalmDB record count".into()))?;
    if num_records == 0 {
        return Err(FormatError::InvalidFormat("PalmDB contains zero records".into()));
    }
    let table_end = PALMDB_HEADER_LEN + usize::from(num_records) * 8;
    if table_end > data.len() {
        return Err(FormatError::InvalidFormat(
            "PalmDB record offset table truncated".into(),
        ));
    }
    let mut record_offsets = Vec::with_capacity(usize::from(num_records));
    for i in 0..usize::from(num_records) {
        let off = read_u32_be(data, PALMDB_HEADER_LEN + i * 8)
            .ok_or_else(|| FormatError::InvalidFormat("invalid record offset".into()))?
            as usize;
        if off > data.len() {
            return Err(FormatError::InvalidFormat(format!(
                "PalmDB record {i} offset {off} exceeds file size {}",
                data.len()
            )));
        }
        record_offsets.push(off);
    }
    Ok(PalmDbHeader {
        name,
        ident,
        num_records,
        record_offsets,
    })
}

fn record_slice<'a>(data: &'a [u8], header: &PalmDbHeader, idx: usize) -> Option<&'a [u8]> {
    let start = *header.record_offsets.get(idx)?;
    let end = header
        .record_offsets
        .get(idx + 1)
        .copied()
        .unwrap_or(data.len());
    if start > end || end > data.len() {
        return None;
    }
    Some(&data[start..end])
}

/// Decompresses a single PalmDOC LZ77 record safely with zero panics on malformed input.
pub fn palmdoc_decompress(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len().saturating_mul(2).min(16384));
    let mut i = 0usize;
    while i < src.len() {
        let b = src[i];
        i += 1;
        match b {
            0x00 | 0x09..=0x7F => out.push(b),
            0x01..=0x08 => {
                let count = usize::from(b);
                let end = i.saturating_add(count).min(src.len());
                out.extend_from_slice(&src[i..end]);
                i = end;
            }
            0x80..=0xBF => {
                if i >= src.len() {
                    break;
                }
                let b2 = src[i];
                i += 1;
                let pair = (u16::from(b) << 8) | u16::from(b2);
                let distance = usize::from((pair >> 3) & 0x07FF);
                let length = usize::from(pair & 0x0007) + 3;
                if distance == 0 || distance > out.len() {
                    continue;
                }
                for _ in 0..length {
                    let ch = out[out.len() - distance];
                    out.push(ch);
                }
            }
            0xC0..=0xFF => {
                out.push(b' ');
                out.push(b ^ 0x80);
            }
        }
        if out.len() > 256 * 1024 {
            break;
        }
    }
    out
}

/// Compresses bytes with PalmDOC LZ77 (used by unit tests and round-trip verification).
pub fn palmdoc_compress(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len());
    let mut i = 0usize;
    while i < src.len() {
        // Space + printable ASCII pair (0x40..=0x7F).
        if src[i] == b' ' && i + 1 < src.len() && (0x40..=0x7F).contains(&src[i + 1]) {
            out.push(src[i + 1] ^ 0x80);
            i += 2;
            continue;
        }
        let b = src[i];
        if b == 0x00 || (0x09..=0x7F).contains(&b) {
            out.push(b);
            i += 1;
        } else {
            let chunk_end = (i + 8).min(src.len());
            out.push((chunk_end - i) as u8);
            out.extend_from_slice(&src[i..chunk_end]);
            i = chunk_end;
        }
    }
    out
}

#[derive(Default)]
struct ExthMeta {
    title: Option<String>,
    authors: Vec<String>,
    language: Option<String>,
    identifier: Option<String>,
    kf8_boundary: Option<usize>,
    cover_offset: Option<usize>,
    thumb_offset: Option<usize>,
}

fn sniff_image_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/jpeg"
    }
}

fn parse_exth(raw: &[u8], utf8: bool) -> ExthMeta {
    let mut meta = ExthMeta::default();
    if raw.len() < 12 || &raw[0..4] != b"EXTH" {
        return meta;
    }
    let count = read_u32_be(raw, 8).unwrap_or(0) as usize;
    let mut pos = 12usize;
    for _ in 0..count.min(256) {
        let Some(rec_type) = read_u32_be(raw, pos) else {
            break;
        };
        let Some(rec_len) = read_u32_be(raw, pos + 4) else {
            break;
        };
        let rec_len = rec_len as usize;
        if rec_len < 8 || pos.saturating_add(rec_len) > raw.len() {
            break;
        }
        let val_bytes = &raw[pos + 8..pos + rec_len];
        let decode = || -> String {
            if utf8 {
                String::from_utf8_lossy(val_bytes).trim().to_string()
            } else {
                let (cow, _, _) = encoding_rs::WINDOWS_1252.decode(val_bytes);
                cow.trim().to_string()
            }
        };
        match rec_type {
            100 => {
                let a = decode();
                if !a.is_empty() {
                    meta.authors.push(a);
                }
            }
            104 => {
                let id = decode();
                if !id.is_empty() {
                    meta.identifier = Some(id);
                }
            }
            121 => {
                if let Some(boundary) = read_u32_be(val_bytes, 0)
                    && boundary != u32::MAX {
                        meta.kf8_boundary = Some(boundary as usize);
                    }
            }
            201 => {
                if let Some(off) = read_u32_be(val_bytes, 0)
                    && off != u32::MAX {
                        meta.cover_offset = Some(off as usize);
                    }
            }
            202 => {
                if let Some(off) = read_u32_be(val_bytes, 0)
                    && off != u32::MAX {
                        meta.thumb_offset = Some(off as usize);
                    }
            }
            503 => {
                let t = decode();
                if !t.is_empty() {
                    meta.title = Some(t);
                }
            }
            524 => {
                let l = decode();
                if !l.is_empty() {
                    meta.language = Some(l);
                }
            }
            _ => {}
        }
        pos += rec_len;
    }
    meta
}

fn trailing_overlap_bytes(record: &[u8], extra_flags: u16) -> usize {
    let mut data = record;
    let mut flags = extra_flags >> 1;
    let mut strip = 0usize;
    while flags != 0 {
        if (flags & 1) != 0 {
            // Decode variable-length trailing size (backwards).
            let mut size = 0usize;
            let mut shift = 0u32;
            let mut consumed = 0usize;
            while consumed < data.len() && consumed < 4 {
                let b = data[data.len() - 1 - consumed];
                consumed += 1;
                size |= usize::from(b & 0x7F) << shift;
                shift += 7;
                if (b & 0x80) != 0 {
                    break;
                }
            }
            let total = size.min(data.len());
            strip = strip.saturating_add(total);
            data = &data[..data.len() - total];
        }
        flags >>= 1;
    }
    if (extra_flags & 1) != 0 && !data.is_empty() {
        let overlap = usize::from(data[data.len() - 1] & 0x03) + 1;
        strip = strip.saturating_add(overlap.min(data.len()));
    }
    strip
}

fn sanitize_kf8_element(el: &mut Element) {
    let orig = std::mem::take(&mut el.children);
    let mut cleaned = Vec::with_capacity(orig.len());
    for child in orig {
        collect_kf8_nodes(child, &mut cleaned);
    }
    el.children = cleaned;
}

fn collect_kf8_nodes(node: DomNode, out: &mut Vec<DomNode>) {
    match node {
        DomNode::Element(mut el) => match el.local_name.as_str() {
            "head" | "meta" | "link" | "style" | "script" | "title" => {}
            "html" | "body" => {
                for child in el.children {
                    collect_kf8_nodes(child, out);
                }
            }
            _ => {
                sanitize_kf8_element(&mut el);
                out.push(DomNode::Element(el));
            }
        },
        DomNode::Text(t) => {
            if !t.trim().is_empty() {
                out.push(DomNode::Text(t));
            }
        }
    }
}

fn find_kf8_doc_boundaries(decoded: &str) -> Vec<usize> {
    let bytes = decoded.as_bytes();
    let mut cuts = Vec::new();
    let mut i = 0usize;
    while i + 5 <= bytes.len() {
        if bytes[i] == b'<' {
            let is_xml = bytes[i..i + 5].eq_ignore_ascii_case(b"<?xml");
            let is_html = bytes[i..i + 5].eq_ignore_ascii_case(b"<html")
                && bytes
                    .get(i + 5)
                    .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>');
            if is_xml {
                cuts.push(i);
                // Skip past `<?xml ...?>` and an immediately following `<html>` so we don't split twice.
                if let Some(rel) = decoded[i..].find("?>") {
                    i += rel + 2;
                    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    if bytes.len().saturating_sub(i) >= 5
                        && bytes[i..i + 5].eq_ignore_ascii_case(b"<html")
                    {
                        i += 5;
                    }
                    continue;
                }
            } else if is_html {
                cuts.push(i);
            }
        }
        i += 1;
    }
    cuts
}

fn kf8_markup_inputs(decoded: &str, source_name: &str) -> Vec<(String, MarkupInput)> {
    let cuts = find_kf8_doc_boundaries(decoded);
    if cuts.len() <= 1 {
        let dom = parse_markup(decoded);
        let mut bodies = Vec::new();
        dom.find_all("body", &mut bodies);
        if bodies.len() <= 1 {
            return vec![(source_name.to_string(), MarkupInput::Parsed(dom))];
        }
        let mut nodes = Vec::new();
        collect_kf8_nodes(DomNode::Element(dom), &mut nodes);
        let synthetic = Element {
            raw_tag: "div".to_string(),
            local_name: "div".to_string(),
            attrs: Vec::new(),
            children: nodes,
            line: 1,
            raw_xml: String::new(),
        };
        return vec![(source_name.to_string(), MarkupInput::Parsed(synthetic))];
    }

    // Concatenated KF8 streams contain multiple <html>/<body> documents and
    // sibling <div> fragments back-to-back. Split into per-document inputs so
    // each chapter builds with bounded size and preserves its own title/content.
    let mut inputs = Vec::with_capacity(cuts.len());
    let mut ranges = Vec::with_capacity(cuts.len() + 1);
    if cuts[0] > 0 && !decoded[..cuts[0]].trim().is_empty() {
        ranges.push((0, cuts[0]));
    }
    for (idx, &start) in cuts.iter().enumerate() {
        let end = cuts.get(idx + 1).copied().unwrap_or(decoded.len());
        if start < end {
            ranges.push((start, end));
        }
    }

    for (part_idx, (start, end)) in ranges.into_iter().enumerate() {
        let chunk = &decoded[start..end];
        if chunk.trim().is_empty() {
            continue;
        }
        let dom = parse_markup(chunk);
        let mut nodes = Vec::new();
        collect_kf8_nodes(DomNode::Element(dom), &mut nodes);
        if nodes.is_empty() {
            continue;
        }
        let synthetic = Element {
            raw_tag: "div".to_string(),
            local_name: "div".to_string(),
            attrs: Vec::new(),
            children: nodes,
            line: 1,
            raw_xml: String::new(),
        };
        inputs.push((
            format!("{source_name}#part-{part_idx}"),
            MarkupInput::Parsed(synthetic),
        ));
    }

    if inputs.is_empty() {
        vec![(source_name.to_string(), MarkupInput::Parsed(parse_markup(decoded)))]
    } else {
        inputs
    }
}

/// Parses an AZW3/MOBI/PalmDOC file from raw bytes into a canonical [`Document`].
pub fn parse_mobi_bytes(bytes: &[u8], source_name: &str) -> Result<Document> {
    let header = parse_palmdb_header(bytes)?;
    if &header.ident != b"BOOKMOBI" && &header.ident != b"TEXTREAD" {
        return Err(FormatError::InvalidFormat(format!(
            "unsupported PalmDB identifier {:?} in `{source_name}`",
            String::from_utf8_lossy(&header.ident)
        )));
    }

    let mut rec0_idx = 0usize;
    let mut rec0 = record_slice(bytes, &header, rec0_idx)
        .ok_or_else(|| FormatError::InvalidFormat("missing PalmDOC record 0".into()))?;
    if rec0.len() < 16 {
        return Err(FormatError::InvalidFormat(
            "PalmDOC header in record 0 truncated (< 16 bytes)".into(),
        ));
    }

    // Detect EXTH 121 KF8 boundary record in combo MOBI6+KF8 files.
    let mut kf8_boundary: Option<usize> = None;
    let mut primary_cover_offset: Option<usize> = None;
    let mut primary_first_image: Option<usize> = None;
    if rec0.len() >= 24 && &rec0[16..20] == b"MOBI" {
        let mobi_len = read_u32_be(rec0, 20).unwrap_or(0) as usize;
        let encoding = read_u32_be(rec0, 28).unwrap_or(1252);
        let first_img = read_u32_be(rec0, 108).unwrap_or(u32::MAX);
        if first_img != u32::MAX {
            primary_first_image = Some(first_img as usize);
        }
        let exth_flags = read_u32_be(rec0, 16 + 112).unwrap_or(0);
        if (exth_flags & 0x40) != 0 {
            let exth_start = 16usize.saturating_add(mobi_len);
            if exth_start < rec0.len() {
                let exth = parse_exth(&rec0[exth_start..], encoding == 65001);
                kf8_boundary = exth.kf8_boundary;
                primary_cover_offset = exth.cover_offset.or(exth.thumb_offset);
            }
        }
    }

    // Jump to KF8 header record when EXTH 121 points to a valid MOBI/KF8 record.
    let mut switched_to_kf8 = false;
    if let Some(boundary) = kf8_boundary
        && boundary > 0 && boundary < usize::from(header.num_records)
            && let Some(kf8_rec0) = record_slice(bytes, &header, boundary)
                && kf8_rec0.len() >= 40 && &kf8_rec0[16..20] == b"MOBI" {
                    let kf8_ver = read_u32_be(kf8_rec0, 36).unwrap_or(0);
                    let kf8_enc = read_u16_be(kf8_rec0, 12).unwrap_or(0);
                    let kf8_comp = read_u16_be(kf8_rec0, 0).unwrap_or(0);
                    if kf8_ver >= 8 && kf8_enc == 0 && matches!(kf8_comp, 1 | 2 | 17480) {
                        rec0_idx = boundary;
                        rec0 = kf8_rec0;
                        switched_to_kf8 = true;
                    }
                }

    let compression = read_u16_be(rec0, 0).unwrap_or(0);
    let text_length = read_u32_be(rec0, 4).unwrap_or(0) as usize;
    let text_record_count = read_u16_be(rec0, 8).unwrap_or(0) as usize;
    let encryption_type = read_u16_be(rec0, 12).unwrap_or(0);

    if encryption_type != 0 {
        return Err(FormatError::EncryptedOrDrm(format!(
            "MOBI/AZW3 `{source_name}` is DRM-encrypted (encryption_type={encryption_type})"
        )));
    }

    match compression {
        1 | 2 | 17480 => {}
        other => {
            return Err(FormatError::UnsupportedCompression(format!(
                "unknown MOBI/PalmDOC compression type {other}"
            )));
        }
    }

    let mut is_utf8 = false;
    let mut title = header.name.clone();
    let mut authors = Vec::new();
    let mut language = "en".to_string();
    let mut identifier = String::new();
    let mut extra_flags = 0u16;
    let mut is_kf8 = switched_to_kf8;
    let mut first_image_index = primary_first_image;
    let mut cover_offset = primary_cover_offset;

    if rec0.len() >= 24 && &rec0[16..20] == b"MOBI" {
        let mobi_len = read_u32_be(rec0, 20).unwrap_or(0) as usize;
        let encoding = read_u32_be(rec0, 28).unwrap_or(1252);
        is_utf8 = encoding == 65001;
        let version = read_u32_be(rec0, 36).unwrap_or(0);
        is_kf8 = is_kf8 || version >= 8;

        if let Some(fi) = read_u32_be(rec0, 108)
            && fi != u32::MAX && (switched_to_kf8 || first_image_index.is_none()) {
                first_image_index = Some(fi as usize);
            }

        if let (Some(fn_off), Some(fn_len)) = (read_u32_be(rec0, 84), read_u32_be(rec0, 88)) {
            let s = fn_off as usize;
            let e = s.saturating_add(fn_len as usize);
            if e <= rec0.len() && fn_len > 0 {
                let raw_title = &rec0[s..e];
                let decoded = if is_utf8 {
                    String::from_utf8_lossy(raw_title).trim().to_string()
                } else {
                    encoding_rs::WINDOWS_1252.decode(raw_title).0.trim().to_string()
                };
                if !decoded.is_empty() {
                    title = decoded;
                }
            }
        }

        if mobi_len >= 228 {
            extra_flags = read_u16_be(rec0, 16 + 226).unwrap_or(0);
        }

        let exth_flags = read_u32_be(rec0, 16 + 112).unwrap_or(0);
        if (exth_flags & 0x40) != 0 {
            let exth_start = 16usize.saturating_add(mobi_len);
            if exth_start < rec0.len() {
                let exth = parse_exth(&rec0[exth_start..], is_utf8);
                if let Some(t) = exth.title {
                    title = t;
                }
                if !exth.authors.is_empty() {
                    authors = exth.authors;
                }
                if let Some(l) = exth.language {
                    language = l;
                }
                if let Some(id) = exth.identifier {
                    identifier = id;
                }
                if let Some(co) = exth.cover_offset.or(exth.thumb_offset) {
                    cover_offset = Some(co);
                }
            }
        }
    }

    let cover_image = match (first_image_index, cover_offset) {
        (Some(base), Some(off)) => {
            let img_rec_idx = base.saturating_add(off);
            record_slice(bytes, &header, img_rec_idx)
                .filter(|data| data.len() > 16)
                .map(|data| (sniff_image_mime(data).to_string(), data.to_vec()))
        }
        _ => None,
    };

    let first_text_rec = rec0_idx + 1;
    let max_rec = usize::from(header.num_records).saturating_sub(first_text_rec);
    let count = text_record_count.min(max_rec);
    if count == 0 {
        return Err(FormatError::EmptyDocument(format!(
            "MOBI/AZW3 `{source_name}` contains zero text records"
        )));
    }

    let mut huff_reader = if compression == 17480 {
        if rec0.len() < 0x78 {
            return Err(FormatError::InvalidFormat(
                "MOBI header truncated before HUFF record offset/count".into(),
            ));
        }
        let huff_offset = read_u32_be(rec0, 0x70).unwrap_or(0) as usize;
        let huff_count = read_u32_be(rec0, 0x74).unwrap_or(0) as usize;
        if huff_count == 0 || huff_count > MAX_HUFF_RECORDS {
            return Err(FormatError::InvalidFormat(format!(
                "invalid HUFF record count {huff_count}"
            )));
        }
        let huff_start = rec0_idx.saturating_add(huff_offset);
        let huff_end = huff_start.saturating_add(huff_count);
        if huff_end > usize::from(header.num_records) {
            return Err(FormatError::InvalidFormat(format!(
                "HUFF/CDIC records [{huff_start}..{huff_end}) exceed PalmDB record count {}",
                header.num_records
            )));
        }
        let mut huff_records = Vec::with_capacity(huff_count);
        for idx in huff_start..huff_end {
            let slice = record_slice(bytes, &header, idx).ok_or_else(|| {
                FormatError::InvalidFormat(format!("missing HUFF/CDIC record {idx}"))
            })?;
            huff_records.push(slice);
        }
        Some(HuffCdicReader::from_records(&huff_records)?)
    } else {
        None
    };

    let mut raw_text = Vec::with_capacity(text_length.min(1024 * 1024));
    for idx in first_text_rec..first_text_rec + count {
        let Some(rec) = record_slice(bytes, &header, idx) else {
            break;
        };
        let strip = if extra_flags != 0 {
            trailing_overlap_bytes(rec, extra_flags)
        } else {
            0
        };
        let trimmed = &rec[..rec.len().saturating_sub(strip)];
        match compression {
            1 => raw_text.extend_from_slice(trimmed),
            2 => raw_text.extend_from_slice(&palmdoc_decompress(trimmed)),
            17480 => {
                let reader = huff_reader.as_mut().expect("HUFF reader initialized");
                let decoded_rec = reader.unpack(trimmed)?;
                raw_text.extend_from_slice(&decoded_rec);
            }
            _ => unreachable!(),
        }
        if raw_text.len() > MAX_DECOMPRESSED_TEXT {
            return Err(FormatError::InvalidFormat(
                "MOBI/AZW3 text stream exceeds maximum safety limit".into(),
            ));
        }
    }
    if text_length > 0 && raw_text.len() > text_length {
        raw_text.truncate(text_length);
    }

    let decoded = if is_utf8 {
        String::from_utf8_lossy(&raw_text).into_owned()
    } else {
        encoding_rs::WINDOWS_1252.decode(&raw_text).0.into_owned()
    };

    let format_label = if is_kf8 || source_name.to_ascii_lowercase().ends_with(".azw3") {
        "AZW3"
    } else {
        "MOBI"
    };

    let mut inventory = Vec::new();
    let chapters = if decoded.contains('<') && decoded.contains('>') {
        let anchors = HashMap::new();
        let inputs = kf8_markup_inputs(&decoded, source_name);
        markup_to_chapters(inputs, &anchors, &language, &mut inventory)
    } else {
        let txt_doc = crate::formats::text::parse_txt_bytes(decoded.as_bytes(), source_name)?;
        inventory = txt_doc.inventory;
        txt_doc.chapters
    };
    let notices = collect_notices(&chapters);
    let mut doc = Document::new(title, format_label, chapters);
    doc.authors = authors;
    doc.language = language;
    doc.identifier = identifier;
    doc.inventory = inventory;
    doc.notices = notices;
    doc.cover_image = cover_image;
    Ok(doc)
}

/// Fast cover extraction from MOBI/AZW3/KF8 EXTH 201 (`CoverOffset`) / 202 (`ThumbOffset`).
pub fn extract_mobi_cover(bytes: &[u8]) -> Option<(String, Vec<u8>)> {
    let header = parse_palmdb_header(bytes).ok()?;
    if &header.ident != b"BOOKMOBI" && &header.ident != b"TEXTREAD" {
        return None;
    }
    let rec0 = record_slice(bytes, &header, 0)?;
    if rec0.len() < 112 || &rec0[16..20] != b"MOBI" {
        return None;
    }
    let mobi_len = read_u32_be(rec0, 20)? as usize;
    let encoding = read_u32_be(rec0, 28).unwrap_or(1252);
    let first_img = read_u32_be(rec0, 108).filter(|&v| v != u32::MAX)? as usize;
    let exth_flags = read_u32_be(rec0, 16 + 112).unwrap_or(0);
    if (exth_flags & 0x40) == 0 {
        return None;
    }
    let exth_start = 16usize.saturating_add(mobi_len);
    let exth = parse_exth(rec0.get(exth_start..)?, encoding == 65001);
    let off = exth.cover_offset.or(exth.thumb_offset)?;
    let data = record_slice(bytes, &header, first_img.saturating_add(off))?;
    if data.len() <= 16 {
        return None;
    }
    Some((sniff_image_mime(data).to_string(), data.to_vec()))
}

/// Parses a MOBI/AZW3 file from disk.
pub fn parse_mobi_file(path: &Path) -> Result<Document> {
    let bytes = std::fs::read(path)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("book.mobi");
    parse_mobi_bytes(&bytes, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_simple_huff() -> Vec<u8> {
        // 2-bit fixed-length Huffman code for 4 dictionary entries (0..=3):
        //   r = (maxcode - code) >> (32 - codelen)
        //   With maxcode_raw = 3, codelen = 2:
        //     bits 00 -> code=0x00.. -> r=3
        //     bits 01 -> code=0x40.. -> r=2
        //     bits 10 -> code=0x80.. -> r=1
        //     bits 11 -> code=0xC0.. -> r=0
        let mut huff = Vec::with_capacity(24 + 256 * 4 + 64 * 4);
        huff.extend_from_slice(b"HUFF\x00\x00\x00\x18");
        huff.extend_from_slice(&24u32.to_be_bytes());
        huff.extend_from_slice(&(24u32 + 256 * 4).to_be_bytes());
        huff.extend_from_slice(&0u32.to_be_bytes());
        huff.extend_from_slice(&0u32.to_be_bytes());
        let entry = (3u32 << 8) | 0x80 | 2;
        for _ in 0..256 {
            huff.extend_from_slice(&entry.to_be_bytes());
        }
        for _ in 0..64 {
            huff.extend_from_slice(&0u32.to_be_bytes());
        }
        huff
    }

    fn build_cdic(entries: &[(&[u8], bool)]) -> Vec<u8> {
        let mut cdic = Vec::new();
        cdic.extend_from_slice(b"CDIC\x00\x00\x00\x10");
        cdic.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        cdic.extend_from_slice(&2u32.to_be_bytes()); // 1 << 2 = 4 slots max
        let mut offset = entries.len() * 2;
        let mut data = Vec::new();
        for &(slice, is_final) in entries {
            cdic.extend_from_slice(&(offset as u16).to_be_bytes());
            let flag = if is_final { 0x8000u16 } else { 0 };
            let blen = flag | (slice.len() as u16);
            data.extend_from_slice(&blen.to_be_bytes());
            data.extend_from_slice(slice);
            offset += 2 + slice.len();
        }
        cdic.extend_from_slice(&data);
        cdic
    }

    #[test]
    fn huff_cdic_unpack_recursive_and_final() {
        let huff = build_simple_huff();
        // Symbol codes: 0 -> 11, 1 -> 10, 2 -> 01, 3 -> 00
        // Entry 0: "Hello " (final)
        // Entry 1: "world" (final)
        // Entry 2: recursive [sym 0, sym 1] => 1110_0000 (wait: 4 bits -> padded byte 0xE0)
        // Wait: unpack consumes full bytes (bitsleft = len*8), so use 4 symbols = 1 byte!
        // Entry 2: compressed [sym 0, sym 1, sym 0, sym 1] = 11_10_11_10 = 0xEE -> "Hello worldHello world"
        // Entry 3: "!" (final)
        let cdic = build_cdic(&[
            (b"Hello ", true),
            (b"world", true),
            (&[0xEE], false),
            (b"!", true),
        ]);
        let mut reader = HuffCdicReader::from_records(&[&huff, &cdic]).expect("load huff/cdic");
        // Stream: [sym 2, sym 3, sym 0, sym 1] = 01_00_11_10 = 0x4E
        let out = reader.unpack(&[0x4E]).expect("unpack");
        assert_eq!(out, b"Hello worldHello world!Hello world");
    }

    #[test]
    fn huff_cdic_detects_cycle() {
        let huff = build_simple_huff();
        // Entry 0 references itself (11_11_11_11 = 0xFF)
        let cdic = build_cdic(&[(&[0xFF], false), (b"a", true), (b"b", true), (b"c", true)]);
        let mut reader = HuffCdicReader::from_records(&[&huff, &cdic]).expect("load huff/cdic");
        let err = reader.unpack(&[0xFF]).expect_err("expected cycle error");
        assert!(err.to_string().contains("cycle"), "unexpected error: {err}");
    }

    #[test]
    fn kf8_concatenated_html_documents_flatten_all_bodies() {
        let html = r#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>Book</title></head><body></body></html>
<div class="body"><p>Intro line.</p></div>
<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>Ch1</title></head><body><h1>Chapter One</h1><p>First real paragraph.</p></body></html>"#;
        let inputs = kf8_markup_inputs(html, "book.azw3");
        assert_eq!(inputs.len(), 2);
        let anchors = HashMap::new();
        let mut inventory = Vec::new();
        let chapters = markup_to_chapters(inputs, &anchors, "en", &mut inventory);
        let joined: String = chapters.iter().map(|c| c.text.as_str()).collect::<Vec<_>>().join("\n");
        assert!(joined.contains("Intro line."), "missing intro: {joined}");
        assert!(joined.contains("First real paragraph."), "missing ch1: {joined}");
        assert!(
            !joined.contains("Ambiguous document body"),
            "unexpected ambiguity warning"
        );
    }
}
