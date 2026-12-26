//! Pure-Rust Manga & Comic archive support (`CBZ`, `CBT`, `CBR`, `CB7`),
//! full `ComicInfo.xml` v2.1 metadata parsing/rendering, header-only image
//! dimension sniffing, and fast single-page/cover extraction.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::error::{FormatError, Result};
use crate::formats::pdf::OcrHook;
use crate::formats::BookFormat;
use crate::ir::{Block, BlockKind, Chapter, CoverageStatus, Document, SourceItem};
use crate::markup::escape_xml;

pub(crate) const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const MAX_TOTAL_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
pub(crate) const MAX_IMAGE_BYTES: u64 = MAX_ENTRY_BYTES;
pub(crate) const MAX_XML_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = MAX_TOTAL_ARCHIVE_BYTES;
const MAX_TAR_ENTRIES: usize = 20_000;
const HEADER_SNIFF_INITIAL_BYTES: u64 = 64 * 1024;
const HEADER_SNIFF_MAX_BYTES: u64 = 2 * 1024 * 1024;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// ComicInfo.xml v2.1 metadata
// ---------------------------------------------------------------------------

/// Per-page metadata entry from `ComicInfo.xml` `<Pages><Page .../></Pages>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComicPageMeta {
    pub image: usize,
    pub page_type: String,
    pub double_page: bool,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
    pub bookmark: Option<String>,
}

/// Full `ComicInfo.xml` v2.1 metadata record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComicInfoMetadata {
    pub title: Option<String>,
    pub series: Option<String>,
    pub number: Option<String>,
    pub volume: Option<i32>,
    pub count: Option<i32>,
    pub summary: Option<String>,
    pub notes: Option<String>,
    pub year: Option<i32>,
    pub month: Option<i32>,
    pub day: Option<i32>,
    pub writer: Option<String>,
    pub penciller: Option<String>,
    pub inker: Option<String>,
    pub colorist: Option<String>,
    pub letterer: Option<String>,
    pub cover_artist: Option<String>,
    pub editor: Option<String>,
    pub translator: Option<String>,
    pub publisher: Option<String>,
    pub imprint: Option<String>,
    pub genre: Option<String>,
    pub tags: Option<String>,
    pub web: Option<String>,
    pub page_count: Option<u32>,
    pub language_iso: Option<String>,
    pub format: Option<String>,
    pub black_and_white: Option<String>,
    /// `"Unknown" | "No" | "Yes" | "YesAndRightToLeft"`
    pub manga: Option<String>,
    pub characters: Option<String>,
    pub teams: Option<String>,
    pub locations: Option<String>,
    pub story_arc: Option<String>,
    pub story_arc_number: Option<String>,
    pub age_rating: Option<String>,
    pub pages: Vec<ComicPageMeta>,
}

impl ComicInfoMetadata {
    /// Returns `true` when `<Manga>` is `"Yes"` or `"YesAndRightToLeft"` (case-insensitive).
    pub fn is_manga(&self) -> bool {
        self.manga
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .is_some_and(|v| v == "yes" || v == "yesandrighttoleft")
    }

    /// Returns `"rtl"` for manga (`Yes` or `YesAndRightToLeft`), otherwise `"ltr"`.
    pub fn reading_direction(&self) -> &'static str {
        if self.is_manga() {
            "rtl"
        } else {
            "ltr"
        }
    }

    /// Deduplicated list of creators across writer, penciller, inker, colorist,
    /// letterer, cover_artist, and translator.
    pub fn creators(&self) -> Vec<String> {
        let fields = [
            self.writer.as_deref(),
            self.penciller.as_deref(),
            self.inker.as_deref(),
            self.colorist.as_deref(),
            self.letterer.as_deref(),
            self.cover_artist.as_deref(),
            self.translator.as_deref(),
        ];
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for field in fields.into_iter().flatten() {
            for part in field.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if seen.insert(part.to_lowercase()) {
                    out.push(part.to_string());
                }
            }
        }
        out
    }

    /// Returns the declared `FrontCover` page index if present in `pages`.
    pub fn front_cover_index(&self) -> Option<usize> {
        self.pages
            .iter()
            .find(|p| p.page_type.eq_ignore_ascii_case("FrontCover"))
            .map(|p| p.image)
    }

    pub(crate) fn page_meta(&self, index: usize) -> Option<&ComicPageMeta> {
        self.pages.iter().find(|p| p.image == index)
    }
}

/// Public per-page descriptor in a [`ComicArchiveManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComicPageEntry {
    pub index: usize,
    pub name: String,
    pub mime: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub is_double_page: bool,
    pub page_type: Option<String>,
    pub bookmark: Option<String>,
}

/// Full manifest returned by [`inspect_comic_archive`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComicArchiveManifest {
    pub format: String,
    pub comic_info: ComicInfoMetadata,
    pub is_manga: bool,
    pub reading_direction: String,
    pub page_count: usize,
    pub pages: Vec<ComicPageEntry>,
}

fn decode_xml_bytes(xml_bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    if let Some(stripped) = xml_bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(stripped);
    }
    if xml_bytes.starts_with(&[0xFF, 0xFE]) {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&xml_bytes[2..]);
        return std::borrow::Cow::Owned(cow.into_owned());
    }
    if xml_bytes.starts_with(&[0xFE, 0xFF]) {
        let (cow, _, _) = encoding_rs::UTF_16BE.decode(&xml_bytes[2..]);
        return std::borrow::Cow::Owned(cow.into_owned());
    }
    String::from_utf8_lossy(xml_bytes)
}

fn escape_xml_full(s: &str) -> String {
    let base = escape_xml(s);
    if base.contains('\'') {
        base.replace('\'', "&apos;")
    } else {
        base
    }
}

fn parse_bool_attr(val: &str) -> bool {
    matches!(val.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes")
}

/// Parses a `ComicInfo.xml` v2.1 payload into [`ComicInfoMetadata`].
/// Malformed XML returns a default/partial struct without panicking.
pub fn parse_comic_info_xml(xml_bytes: &[u8]) -> ComicInfoMetadata {
    let mut info = ComicInfoMetadata::default();
    let text = decode_xml_bytes(xml_bytes);
    let Ok(doc) = roxmltree::Document::parse(&text) else {
        return info;
    };
    for node in doc.root_element().children().filter(|n| n.is_element()) {
        let tag = node.tag_name().name().to_ascii_lowercase();
        if tag == "pages" {
            for page_node in node.children().filter(|n| n.is_element()) {
                if !page_node.tag_name().name().eq_ignore_ascii_case("page") {
                    continue;
                }
                let mut pm = ComicPageMeta::default();
                let mut has_image = false;
                for attr in page_node.attributes() {
                    let k = attr.name().to_ascii_lowercase();
                    let v = attr.value().trim();
                    match k.as_str() {
                        "image" => {
                            if let Ok(idx) = v.parse::<usize>() {
                                pm.image = idx;
                                has_image = true;
                            }
                        }
                        "type" => pm.page_type = v.to_string(),
                        "doublepage" => pm.double_page = parse_bool_attr(v),
                        "imagewidth" => pm.image_width = v.parse::<u32>().ok().filter(|&x| x > 0),
                        "imageheight" => pm.image_height = v.parse::<u32>().ok().filter(|&x| x > 0),
                        "bookmark" if !v.is_empty() => pm.bookmark = Some(v.to_string()),
                        _ => {}
                    }
                }
                if has_image {
                    info.pages.push(pm);
                }
            }
            continue;
        }
        let val = node.text().map(str::trim).unwrap_or("");
        if val.is_empty() {
            continue;
        }
        match tag.as_str() {
            "title" => info.title = Some(val.to_string()),
            "series" => info.series = Some(val.to_string()),
            "number" => info.number = Some(val.to_string()),
            "volume" => info.volume = val.parse::<i32>().ok(),
            "count" => info.count = val.parse::<i32>().ok(),
            "summary" => info.summary = Some(val.to_string()),
            "notes" => info.notes = Some(val.to_string()),
            "year" => info.year = val.parse::<i32>().ok(),
            "month" => info.month = val.parse::<i32>().ok(),
            "day" => info.day = val.parse::<i32>().ok(),
            "writer" => info.writer = Some(val.to_string()),
            "penciller" => info.penciller = Some(val.to_string()),
            "inker" => info.inker = Some(val.to_string()),
            "colorist" => info.colorist = Some(val.to_string()),
            "letterer" => info.letterer = Some(val.to_string()),
            "coverartist" => info.cover_artist = Some(val.to_string()),
            "editor" => info.editor = Some(val.to_string()),
            "translator" => info.translator = Some(val.to_string()),
            "publisher" => info.publisher = Some(val.to_string()),
            "imprint" => info.imprint = Some(val.to_string()),
            "genre" => info.genre = Some(val.to_string()),
            "tags" => info.tags = Some(val.to_string()),
            "web" => info.web = Some(val.to_string()),
            "pagecount" => info.page_count = val.parse::<u32>().ok(),
            "languageiso" => info.language_iso = Some(val.to_ascii_lowercase()),
            "format" => info.format = Some(val.to_string()),
            "blackandwhite" => info.black_and_white = Some(val.to_string()),
            "manga" => info.manga = Some(val.to_string()),
            "characters" => info.characters = Some(val.to_string()),
            "teams" => info.teams = Some(val.to_string()),
            "locations" => info.locations = Some(val.to_string()),
            "storyarc" => info.story_arc = Some(val.to_string()),
            "storyarcnumber" => info.story_arc_number = Some(val.to_string()),
            "agerating" => info.age_rating = Some(val.to_string()),
            _ => {}
        }
    }
    info
}

fn push_xml_opt_str(out: &mut String, tag: &str, value: &Option<String>) {
    if let Some(v) = value.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str("  <");
        out.push_str(tag);
        out.push('>');
        out.push_str(&escape_xml_full(v));
        out.push_str("</");
        out.push_str(tag);
        out.push_str(">\n");
    }
}

fn push_xml_opt_disp<T: std::fmt::Display>(out: &mut String, tag: &str, value: Option<T>) {
    if let Some(v) = value {
        out.push_str("  <");
        out.push_str(tag);
        out.push('>');
        out.push_str(&v.to_string());
        out.push_str("</");
        out.push_str(tag);
        out.push_str(">\n");
    }
}

/// Renders [`ComicInfoMetadata`] as a properly XML-escaped `ComicInfo.xml` v2.1 document.
pub fn render_comic_info_xml(info: &ComicInfoMetadata) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <ComicInfo xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" \
         xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n",
    );
    push_xml_opt_str(&mut out, "Title", &info.title);
    push_xml_opt_str(&mut out, "Series", &info.series);
    push_xml_opt_str(&mut out, "Number", &info.number);
    push_xml_opt_disp(&mut out, "Volume", info.volume);
    push_xml_opt_disp(&mut out, "Count", info.count);
    push_xml_opt_str(&mut out, "Summary", &info.summary);
    push_xml_opt_str(&mut out, "Notes", &info.notes);
    push_xml_opt_disp(&mut out, "Year", info.year);
    push_xml_opt_disp(&mut out, "Month", info.month);
    push_xml_opt_disp(&mut out, "Day", info.day);
    push_xml_opt_str(&mut out, "Writer", &info.writer);
    push_xml_opt_str(&mut out, "Penciller", &info.penciller);
    push_xml_opt_str(&mut out, "Inker", &info.inker);
    push_xml_opt_str(&mut out, "Colorist", &info.colorist);
    push_xml_opt_str(&mut out, "Letterer", &info.letterer);
    push_xml_opt_str(&mut out, "CoverArtist", &info.cover_artist);
    push_xml_opt_str(&mut out, "Editor", &info.editor);
    push_xml_opt_str(&mut out, "Translator", &info.translator);
    push_xml_opt_str(&mut out, "Publisher", &info.publisher);
    push_xml_opt_str(&mut out, "Imprint", &info.imprint);
    push_xml_opt_str(&mut out, "Genre", &info.genre);
    push_xml_opt_str(&mut out, "Tags", &info.tags);
    push_xml_opt_str(&mut out, "Web", &info.web);
    push_xml_opt_disp(&mut out, "PageCount", info.page_count);
    push_xml_opt_str(&mut out, "LanguageISO", &info.language_iso);
    push_xml_opt_str(&mut out, "Format", &info.format);
    push_xml_opt_str(&mut out, "BlackAndWhite", &info.black_and_white);
    push_xml_opt_str(&mut out, "Manga", &info.manga);
    push_xml_opt_str(&mut out, "Characters", &info.characters);
    push_xml_opt_str(&mut out, "Teams", &info.teams);
    push_xml_opt_str(&mut out, "Locations", &info.locations);
    push_xml_opt_str(&mut out, "StoryArc", &info.story_arc);
    push_xml_opt_str(&mut out, "StoryArcNumber", &info.story_arc_number);
    push_xml_opt_str(&mut out, "AgeRating", &info.age_rating);

    if !info.pages.is_empty() {
        out.push_str("  <Pages>\n");
        for p in &info.pages {
            out.push_str("    <Page Image=\"");
            out.push_str(&p.image.to_string());
            out.push('"');
            if !p.page_type.trim().is_empty() {
                out.push_str(" Type=\"");
                out.push_str(&escape_xml_full(p.page_type.trim()));
                out.push('"');
            }
            if p.double_page {
                out.push_str(" DoublePage=\"true\"");
            }
            if let Some(w) = p.image_width {
                out.push_str(" ImageWidth=\"");
                out.push_str(&w.to_string());
                out.push('"');
            }
            if let Some(h) = p.image_height {
                out.push_str(" ImageHeight=\"");
                out.push_str(&h.to_string());
                out.push('"');
            }
            if let Some(bm) = p.bookmark.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                out.push_str(" Bookmark=\"");
                out.push_str(&escape_xml_full(bm));
                out.push('"');
            }
            out.push_str(" />\n");
        }
        out.push_str("  </Pages>\n");
    }

    out.push_str("</ComicInfo>\n");
    out
}

// ---------------------------------------------------------------------------
// Fast header-only image dimension sniffer
// ---------------------------------------------------------------------------

fn nonzero_dims(w: u32, h: u32) -> Option<(u32, u32)> {
    if w == 0 || h == 0 {
        None
    } else {
        Some((w, h))
    }
}

fn read_u16_be(bytes: &[u8], off: usize) -> Option<u16> {
    let s = bytes.get(off..off.checked_add(2)?)?;
    Some(u16::from_be_bytes([s[0], s[1]]))
}

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let s = bytes.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u24_le(bytes: &[u8], off: usize) -> Option<u32> {
    let s = bytes.get(off..off.checked_add(3)?)?;
    Some(u32::from(s[0]) | (u32::from(s[1]) << 8) | (u32::from(s[2]) << 16))
}

fn read_u32_be(bytes: &[u8], off: usize) -> Option<u32> {
    let s = bytes.get(off..off.checked_add(4)?)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let s = bytes.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_i32_le(bytes: &[u8], off: usize) -> Option<i32> {
    let s = bytes.get(off..off.checked_add(4)?)?;
    Some(i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn sniff_png(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if !bytes.starts_with(SIG) {
        return None;
    }
    let chunk_type = bytes.get(12..16)?;
    if chunk_type != b"IHDR" {
        return None;
    }
    let chunk_len = read_u32_be(bytes, 8)?;
    if chunk_len < 13 {
        return None;
    }
    let w = read_u32_be(bytes, 16)?;
    let h = read_u32_be(bytes, 20)?;
    nonzero_dims(w, h)
}

fn sniff_gif(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a") {
        return None;
    }
    let w = u32::from(read_u16_le(bytes, 6)?);
    let h = u32::from(read_u16_le(bytes, 8)?);
    nonzero_dims(w, h)
}

fn sniff_bmp(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(b"BM") {
        return None;
    }
    let dib_size = read_u32_le(bytes, 14)?;
    if dib_size == 12 {
        let w = u32::from(read_u16_le(bytes, 18)?);
        let h = u32::from(read_u16_le(bytes, 20)?);
        nonzero_dims(w, h)
    } else if dib_size >= 40 {
        let w_raw = read_i32_le(bytes, 18)?;
        let h_raw = read_i32_le(bytes, 22)?;
        if w_raw <= 0 || h_raw == 0 {
            return None;
        }
        nonzero_dims(w_raw as u32, h_raw.unsigned_abs())
    } else {
        None
    }
}

fn sniff_jpeg(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut pos = 2usize;
    while pos < bytes.len() {
        // Advance to marker prefix 0xFF.
        if bytes[pos] != 0xFF {
            return None;
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        let marker = *bytes.get(pos)?;
        pos += 1;

        match marker {
            // Standalone markers without payload length.
            0x00 | 0x01 | 0xD0..=0xD8 => continue,
            // EOI / SOS: no SOF found before image scan.
            0xD9 | 0xDA => return None,
            // SOF0 / SOF1 / SOF2 / SOF3 (baseline, extended, progressive, lossless).
            0xC0..=0xC3 => {
                let seg_len = usize::from(read_u16_be(bytes, pos)?);
                if seg_len < 7 || pos.checked_add(seg_len)? > bytes.len() {
                    return None;
                }
                let h = u32::from(read_u16_be(bytes, pos.checked_add(3)?)?);
                let w = u32::from(read_u16_be(bytes, pos.checked_add(5)?)?);
                return nonzero_dims(w, h);
            }
            _ => {
                let seg_len = usize::from(read_u16_be(bytes, pos)?);
                if seg_len < 2 {
                    return None;
                }
                pos = pos.checked_add(seg_len)?;
                if pos > bytes.len() {
                    return None;
                }
            }
        }
    }
    None
}

fn sniff_webp(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(0..4)? != b"RIFF" || bytes.get(8..12)? != b"WEBP" {
        return None;
    }
    let chunk = bytes.get(12..16)?;
    match chunk {
        b"VP8 " => {
            // Need chunk header (8) + 3-byte frame tag + 3-byte start code + 2w + 2h = 30 bytes.
            if bytes.len() < 30 {
                return None;
            }
            // Bit 0 of frame tag == 0 for keyframes.
            if (bytes[20] & 0x01) != 0 {
                return None;
            }
            if bytes.get(23..26)? != [0x9D, 0x01, 0x2A] {
                return None;
            }
            let w = u32::from(read_u16_le(bytes, 26)? & 0x3FFF);
            let h = u32::from(read_u16_le(bytes, 28)? & 0x3FFF);
            nonzero_dims(w, h)
        }
        b"VP8L" => {
            if bytes.len() < 25 || bytes[20] != 0x2F {
                return None;
            }
            let bits = read_u32_le(bytes, 21)?;
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            nonzero_dims(w, h)
        }
        b"VP8X" => {
            if bytes.len() < 30 {
                return None;
            }
            let w = read_u24_le(bytes, 24)?.checked_add(1)?;
            let h = read_u24_le(bytes, 27)?.checked_add(1)?;
            nonzero_dims(w, h)
        }
        _ => None,
    }
}

/// Sniffs `(width, height)` from image file headers without decoding pixels.
/// Supports PNG (`IHDR`), JPEG (`SOF0`-`SOF3`), WebP (`VP8 `, `VP8L`, `VP8X`),
/// GIF (`GIF87a`/`GIF89a`), and BMP. Safely returns `None` on truncated, corrupt,
/// zero-dimension, or unrecognized inputs.
pub fn sniff_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    sniff_png(bytes)
        .or_else(|| sniff_jpeg(bytes))
        .or_else(|| sniff_webp(bytes))
        .or_else(|| sniff_gif(bytes))
        .or_else(|| sniff_bmp(bytes))
}

// ---------------------------------------------------------------------------
// Shared archive helpers & magic detection
// ---------------------------------------------------------------------------

pub(crate) fn is_gzip_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1F, 0x8B])
}

pub(crate) fn is_tar_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 262 && &bytes[257..262] == b"ustar"
}

pub(crate) fn is_rar_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"Rar!")
}

pub(crate) fn is_7z_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C])
}

pub(crate) fn image_mime_for_name(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        Some("image/jpeg")
    } else if lower.ends_with(".png") {
        Some("image/png")
    } else if lower.ends_with(".webp") {
        Some("image/webp")
    } else if lower.ends_with(".gif") {
        Some("image/gif")
    } else if lower.ends_with(".bmp") {
        Some("image/bmp")
    } else if lower.ends_with(".avif") {
        Some("image/avif")
    } else {
        None
    }
}

pub(crate) fn is_comic_info_name(name: &str) -> bool {
    name.rsplit(['/', '\\'])
        .next()
        .is_some_and(|b| b.eq_ignore_ascii_case("ComicInfo.xml"))
}

pub(crate) fn is_ignored_archive_entry(name: &str) -> bool {
    let trimmed = name.trim_start_matches("./");
    trimmed.starts_with("__MACOSX/")
        || trimmed == "__MACOSX"
        || trimmed
            .rsplit(['/', '\\'])
            .next()
            .is_some_and(|base| base.starts_with("._"))
}

/// Validates and normalizes an archive entry name, rejecting NUL bytes,
/// absolute paths, Windows drive prefixes, and `..` traversal components.
/// Returns `Ok("")` for benign root directory markers like `"."` or `"./"`.
pub(crate) fn normalize_archive_entry_name(name: &str) -> Result<String> {
    if name.contains('\0') {
        return Err(FormatError::InvalidFormat(
            "archive entry name contains NUL byte".to_string(),
        ));
    }
    let bytes = name.as_bytes();
    if name.starts_with('/') || name.starts_with('\\') {
        return Err(FormatError::InvalidFormat(format!(
            "absolute path rejected in archive entry `{name}`"
        )));
    }
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(FormatError::InvalidFormat(format!(
            "drive-prefixed path rejected in archive entry `{name}`"
        )));
    }
    let mut parts = Vec::new();
    for seg in name.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(FormatError::InvalidFormat(format!(
                "path traversal rejected in archive entry `{name}`"
            )));
        }
        parts.push(seg);
    }
    Ok(parts.join("/"))
}

/// Validates an archive entry name, rejecting traversal, absolute paths,
/// NUL bytes, drive prefixes, and empty names.
pub(crate) fn validate_archive_entry_name(name: &str) -> Result<String> {
    let clean = normalize_archive_entry_name(name)?;
    if clean.is_empty() {
        return Err(FormatError::InvalidFormat(format!(
            "empty archive entry name `{name}`"
        )));
    }
    Ok(clean)
}

/// Natural sort order so `page2.jpg` precedes `page10.jpg`.
pub(crate) fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut ia, mut ib) = (a.bytes().peekable(), b.bytes().peekable());
    while ia.peek().is_some() && ib.peek().is_some() {
        let ca = *ia.peek().unwrap();
        let cb = *ib.peek().unwrap();
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let mut na = String::new();
            while ia.peek().is_some_and(|c| c.is_ascii_digit()) {
                na.push(ia.next().unwrap() as char);
            }
            let mut nb = String::new();
            while ib.peek().is_some_and(|c| c.is_ascii_digit()) {
                nb.push(ib.next().unwrap() as char);
            }
            let trimmed_a = na.trim_start_matches('0');
            let trimmed_b = nb.trim_start_matches('0');
            let ord = trimmed_a
                .len()
                .cmp(&trimmed_b.len())
                .then_with(|| trimmed_a.cmp(trimmed_b))
                .then_with(|| na.len().cmp(&nb.len()));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let ord = ca.to_ascii_lowercase().cmp(&cb.to_ascii_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
            ia.next();
            ib.next();
        }
    }
    ia.count().cmp(&ib.count())
}

fn choose_cover_index(info: &ComicInfoMetadata, page_count: usize) -> Option<usize> {
    if page_count == 0 {
        return None;
    }
    if let Some(fc) = info.front_cover_index()
        && fc < page_count {
            return Some(fc);
        }
    Some(0)
}

type RawComicPage = (String, &'static str, Option<(u32, u32)>);
type CollectedComicEntries = (Option<String>, Vec<(String, &'static str)>);

fn build_manifest(
    format: &str,
    comic_info: ComicInfoMetadata,
    pages_raw: Vec<RawComicPage>,
) -> ComicArchiveManifest {
    let is_manga = comic_info.is_manga();
    let reading_direction = comic_info.reading_direction().to_string();
    let pages: Vec<ComicPageEntry> = pages_raw
        .into_iter()
        .enumerate()
        .map(|(index, (name, mime, sniffed))| {
            let meta = comic_info.page_meta(index);
            let width = sniffed
                .map(|(w, _)| w)
                .or_else(|| meta.and_then(|m| m.image_width));
            let height = sniffed
                .map(|(_, h)| h)
                .or_else(|| meta.and_then(|m| m.image_height));
            let auto_double = matches!((width, height), (Some(w), Some(h)) if w > h);
            let is_double_page = meta.is_some_and(|m| m.double_page) || auto_double;
            let page_type = meta
                .map(|m| m.page_type.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let bookmark = meta.and_then(|m| m.bookmark.clone());
            ComicPageEntry {
                index,
                name,
                mime: mime.to_string(),
                width,
                height,
                is_double_page,
                page_type,
                bookmark,
            }
        })
        .collect();
    let page_count = pages.len();
    ComicArchiveManifest {
        format: format.to_string(),
        comic_info,
        is_manga,
        reading_direction,
        page_count,
        pages,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_comic_document(
    format: &str,
    id_prefix: &str,
    source_name: &str,
    info: ComicInfoMetadata,
    page_names: &[(String, &'static str)],
    cover_image: Option<(String, Vec<u8>)>,
    raw_archive_bytes: &[u8],
    ocr_hook: Option<&dyn OcrHook>,
) -> Result<Document> {
    if page_names.is_empty() {
        return Err(FormatError::EmptyDocument(format!(
            "{format} `{source_name}` contains no image pages"
        )));
    }

    let fallback_title = Path::new(source_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .to_string();
    let title = info
        .title
        .clone()
        .or_else(|| match (&info.series, &info.number) {
            (Some(s), Some(n)) => Some(format!("{s} #{n}")),
            (Some(s), None) => Some(s.clone()),
            _ => None,
        })
        .unwrap_or(fallback_title);

    let mut inventory = Vec::with_capacity(page_names.len());
    let mut blocks = Vec::new();
    let mut notices = Vec::new();

    if let Some(summary) = &info.summary {
        let mut sb = Block::new(
            format!("{id_prefix}:summary"),
            BlockKind::Paragraph,
            "ComicInfo.xml",
            summary.clone(),
        );
        sb.separator = "\n\n".to_string();
        blocks.push(sb);
    }

    for (idx, (page_name, _mime)) in page_names.iter().enumerate() {
        let page_num = idx + 1;
        let loc = format!("page {page_num} ({page_name})");
        if let Some(hook) = ocr_hook {
            match hook.recognize_page(page_num, raw_archive_bytes) {
                Ok(regions) if !regions.is_empty() => {
                    inventory.push(SourceItem::new(
                        loc.clone(),
                        CoverageStatus::Readable,
                        "OCR",
                    ));
                    for (r_idx, r) in regions.into_iter().enumerate() {
                        let mut b = Block::new(
                            format!("{id_prefix}:{page_num}:{}", r_idx + 1),
                            BlockKind::Paragraph,
                            loc.clone(),
                            r.text,
                        );
                        b.bbox = r.bbox;
                        b.confidence = r.confidence;
                        b.separator = if r_idx == 0 {
                            "\n\n".into()
                        } else {
                            "\n".into()
                        };
                        blocks.push(b);
                    }
                    continue;
                }
                Ok(_) => {}
                Err(e) => notices.push(format!("{loc}: OCR failed: {e}")),
            }
        }
        inventory.push(SourceItem::new(
            loc.clone(),
            CoverageStatus::Readable,
            "comic page image",
        ));
        let mut fb = Block::new(
            format!("{id_prefix}:{page_num}:img"),
            BlockKind::Figure,
            loc,
            format!("[Comic page {page_num}: {page_name}]"),
        );
        fb.separator = "\n\n".to_string();
        blocks.push(fb);
    }

    let chapter = Chapter::from_blocks(title.clone(), blocks);
    let mut doc = Document::new(title, format, vec![chapter]);
    doc.authors = info.creators();
    doc.language = info.language_iso.unwrap_or_else(|| "en".to_string());
    doc.inventory = inventory;
    doc.notices = notices;
    doc.cover_image = cover_image;
    Ok(doc)
}

// ---------------------------------------------------------------------------
// CBZ helpers (header-only sniffing + manifest + single-page extraction)
// ---------------------------------------------------------------------------

fn read_zip_prefix(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    limit: u64,
    total_read: &mut u64,
) -> Result<Vec<u8>> {
    let remaining = MAX_TOTAL_ARCHIVE_BYTES.saturating_sub(*total_read);
    if remaining == 0 {
        return Err(FormatError::InvalidFormat(format!(
            "CBZ archive cumulative decompressed size exceeds {MAX_TOTAL_ARCHIVE_BYTES} bytes"
        )));
    }
    let effective = limit.min(remaining);
    let entry = archive
        .by_name(name)
        .map_err(|e| FormatError::Zip(format!("missing CBZ entry `{name}`: {e}")))?;
    let cap = effective.min(entry.size());
    let mut buf = Vec::with_capacity(cap.min(64 * 1024) as usize);
    entry.take(effective).read_to_end(&mut buf)?;
    *total_read = total_read.saturating_add(buf.len() as u64);
    Ok(buf)
}

pub(crate) fn read_zip_entry_budgeted(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    per_entry_limit: u64,
    total_read: &mut u64,
    max_total_bytes: u64,
    context: &str,
) -> Result<Vec<u8>> {
    let remaining = max_total_bytes.saturating_sub(*total_read);
    let entry = archive
        .by_name(name)
        .map_err(|e| FormatError::Zip(format!("missing {context} entry `{name}`: {e}")))?;
    if entry.size() > per_entry_limit {
        return Err(FormatError::InvalidFormat(format!(
            "{context} entry `{name}` exceeds {per_entry_limit} bytes"
        )));
    }
    if entry.size() > remaining {
        return Err(FormatError::InvalidFormat(format!(
            "{context} archive cumulative decompressed size exceeds {max_total_bytes} bytes"
        )));
    }
    let effective_limit = per_entry_limit.min(remaining);
    let mut buf = Vec::with_capacity(entry.size().min(1024 * 1024) as usize);
    entry.take(effective_limit.saturating_add(1)).read_to_end(&mut buf)?;
    let read_len = buf.len() as u64;
    if read_len > per_entry_limit {
        return Err(FormatError::InvalidFormat(format!(
            "{context} entry `{name}` decompressed past per-entry limit of {per_entry_limit} bytes"
        )));
    }
    if read_len > remaining {
        return Err(FormatError::InvalidFormat(format!(
            "{context} archive decompressed past cumulative limit of {max_total_bytes} bytes"
        )));
    }
    *total_read = total_read.saturating_add(read_len);
    Ok(buf)
}

pub(crate) fn read_zip_entry_capped(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    limit: u64,
) -> Result<Vec<u8>> {
    let mut total_read = 0u64;
    read_zip_entry_budgeted(
        archive,
        name,
        limit,
        &mut total_read,
        MAX_TOTAL_ARCHIVE_BYTES,
        "CBZ",
    )
}

pub(crate) fn collect_cbz_entries(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
) -> Result<CollectedComicEntries> {
    let mut comic_info_name = None;
    let mut pages = Vec::new();
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| FormatError::Zip(format!("corrupt CBZ entry at index {i}: {e}")))?;
        let raw_name = entry.name().to_string();
        if is_ignored_archive_entry(&raw_name) {
            continue;
        }
        let is_dir = entry.is_dir();
        let clean = normalize_archive_entry_name(&raw_name)?;
        if is_dir || clean.is_empty() {
            continue;
        }
        if comic_info_name.is_none() && is_comic_info_name(&raw_name) {
            comic_info_name = Some(raw_name);
            continue;
        }
        if let Some(mime) = image_mime_for_name(&clean) {
            pages.push((raw_name, mime));
        }
    }
    pages.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    Ok((comic_info_name, pages))
}

fn sniff_zip_image_dims(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    entry_name: &str,
    total_read: &mut u64,
) -> Option<(u32, u32)> {
    let head = read_zip_prefix(archive, entry_name, HEADER_SNIFF_INITIAL_BYTES, total_read).ok()?;
    if let Some(dims) = sniff_image_dimensions(&head) {
        return Some(dims);
    }
    if head.len() as u64 == HEADER_SNIFF_INITIAL_BYTES && head.starts_with(&[0xFF, 0xD8]) {
        let bigger = read_zip_prefix(archive, entry_name, HEADER_SNIFF_MAX_BYTES, total_read).ok()?;
        return sniff_image_dimensions(&bigger);
    }
    None
}

fn inspect_cbz_bytes(bytes: &[u8]) -> Result<ComicArchiveManifest> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| FormatError::Zip(format!("invalid CBZ archive: {e}")))?;
    let (ci_name, pages) = collect_cbz_entries(&mut archive)?;
    let mut total_read = 0u64;
    let info = if let Some(name) = ci_name {
        let raw = read_zip_entry_budgeted(
            &mut archive,
            &name,
            MAX_XML_BYTES,
            &mut total_read,
            MAX_TOTAL_ARCHIVE_BYTES,
            "CBZ",
        )?;
        parse_comic_info_xml(&raw)
    } else {
        ComicInfoMetadata::default()
    };
    let mut pages_raw = Vec::with_capacity(pages.len());
    for (name, mime) in pages {
        let dims = sniff_zip_image_dims(&mut archive, &name, &mut total_read);
        pages_raw.push((name, mime, dims));
    }
    Ok(build_manifest("CBZ", info, pages_raw))
}

fn extract_cbz_page_bytes(bytes: &[u8], page_index: usize) -> Result<(String, Vec<u8>)> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| FormatError::Zip(format!("invalid CBZ archive: {e}")))?;
    let (_ci_name, pages) = collect_cbz_entries(&mut archive)?;
    let (name, mime) = pages.get(page_index).ok_or_else(|| {
        FormatError::InvalidArgument(format!(
            "CBZ page index {page_index} out of range (page_count={})",
            pages.len()
        ))
    })?;
    let data = read_zip_entry_capped(&mut archive, name, MAX_IMAGE_BYTES)?;
    Ok(((*mime).to_string(), data))
}

// ---------------------------------------------------------------------------
// CBT: pure-Rust USTAR / PAX TAR reader (+ gzip via flate2)
// ---------------------------------------------------------------------------

struct TarEntryMeta {
    name: String,
    data_offset: usize,
    size: usize,
    mime: Option<&'static str>,
    is_comic_info: bool,
}

fn maybe_decompress_gzip(bytes: &[u8]) -> Result<std::borrow::Cow<'_, [u8]>> {
    if !is_gzip_magic(bytes) {
        return Ok(std::borrow::Cow::Borrowed(bytes));
    }
    let decoder = GzDecoder::new(Cursor::new(bytes));
    let mut out = Vec::new();
    decoder
        .take(MAX_ARCHIVE_BYTES + 1)
        .read_to_end(&mut out)
        .map_err(|e| FormatError::InvalidFormat(format!("corrupt gzip CBT archive: {e}")))?;
    if out.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(FormatError::InvalidFormat(
            "decompressed CBT archive exceeds maximum size limit".to_string(),
        ));
    }
    Ok(std::borrow::Cow::Owned(out))
}

fn cstr_from_tar(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

fn parse_tar_octal(field: &[u8]) -> Result<u64> {
    // Support GNU base-256 positive integer encoding when high bit is set.
    if let Some(&first) = field.first()
        && (first & 0x80) != 0 {
            if (first & 0x40) != 0 {
                return Err(FormatError::InvalidFormat(
                    "negative TAR numeric field rejected".to_string(),
                ));
            }
            let mut acc = u64::from(first & 0x7F);
            for &b in &field[1..] {
                acc = acc
                    .checked_shl(8)
                    .and_then(|v| v.checked_add(u64::from(b)))
                    .ok_or_else(|| FormatError::InvalidFormat("TAR size overflow".to_string()))?;
            }
            return Ok(acc);
        }
    let s = cstr_from_tar(field);
    let trimmed = s.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\0');
    if trimmed.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(trimmed, 8)
        .map_err(|_| FormatError::InvalidFormat(format!("invalid TAR octal field `{trimmed}`")))
}

fn verify_tar_checksum(header: &[u8]) -> bool {
    if header.len() < 512 {
        return false;
    }
    let Ok(expected) = parse_tar_octal(&header[148..156]) else {
        return false;
    };
    let mut unsigned_sum: u64 = 0;
    let mut signed_sum: i64 = 0;
    for (idx, &b) in header[..512].iter().enumerate() {
        let val = if (148..156).contains(&idx) { b' ' } else { b };
        unsigned_sum += u64::from(val);
        signed_sum += i64::from(val as i8);
    }
    unsigned_sum == expected || (signed_sum >= 0 && signed_sum as u64 == expected)
}

fn parse_pax_headers(data: &[u8]) -> (Option<String>, Option<u64>) {
    let mut path_override = None;
    let mut size_override = None;
    let mut pos = 0usize;
    while pos < data.len() {
        let Some(space_rel) = data[pos..].iter().position(|&b| b == b' ') else {
            break;
        };
        let Ok(len_str) = std::str::from_utf8(&data[pos..pos + space_rel]) else {
            break;
        };
        let Ok(rec_len) = len_str.parse::<usize>() else {
            break;
        };
        if rec_len == 0 {
            break;
        }
        let Some(rec_end) = pos.checked_add(rec_len) else {
            break;
        };
        if rec_end > data.len() || pos + space_rel + 1 >= rec_end {
            break;
        }
        let kv = &data[pos + space_rel + 1..rec_end];
        let kv = kv.strip_suffix(b"\n").unwrap_or(kv);
        if let Some(eq) = kv.iter().position(|&b| b == b'=') {
            let key = &kv[..eq];
            let val = &kv[eq + 1..];
            if key == b"path" {
                path_override = Some(String::from_utf8_lossy(val).into_owned());
            } else if key == b"size"
                && let Ok(s) = std::str::from_utf8(val)
                    && let Ok(sz) = s.trim().parse::<u64>() {
                        size_override = Some(sz);
                    }
        }
        pos = rec_end;
    }
    (path_override, size_override)
}

fn scan_tar_entries(tar: &[u8]) -> Result<(Option<TarEntryMeta>, Vec<TarEntryMeta>)> {
    let mut pos = 0usize;
    let mut entries_seen = 0usize;
    let mut pax_path: Option<String> = None;
    let mut pax_size: Option<u64> = None;
    let mut gnu_long_name: Option<String> = None;
    let mut comic_info: Option<TarEntryMeta> = None;
    let mut pages = Vec::new();

    while pos + 512 <= tar.len() {
        let header = &tar[pos..pos + 512];
        if header.iter().all(|&b| b == 0) {
            break;
        }
        if !verify_tar_checksum(header) {
            return Err(FormatError::InvalidFormat(
                "invalid TAR header checksum".to_string(),
            ));
        }
        entries_seen += 1;
        if entries_seen > MAX_TAR_ENTRIES {
            return Err(FormatError::InvalidFormat(
                "TAR archive exceeds maximum entry count".to_string(),
            ));
        }

        let header_size = parse_tar_octal(&header[124..136])?;
        let raw_size = pax_size.take().unwrap_or(header_size);
        if raw_size > MAX_ARCHIVE_BYTES {
            return Err(FormatError::InvalidFormat(
                "TAR entry exceeds maximum size limit".to_string(),
            ));
        }
        let size = usize::try_from(raw_size)
            .map_err(|_| FormatError::InvalidFormat("TAR entry size overflow".to_string()))?;

        let data_offset = pos
            .checked_add(512)
            .ok_or_else(|| FormatError::InvalidFormat("TAR offset overflow".to_string()))?;
        let data_end = data_offset
            .checked_add(size)
            .ok_or_else(|| FormatError::InvalidFormat("TAR entry end overflow".to_string()))?;
        if data_end > tar.len() {
            return Err(FormatError::InvalidFormat(
                "truncated TAR entry payload".to_string(),
            ));
        }
        let padded_size = size
            .checked_add(511)
            .map(|n| n & !511)
            .ok_or_else(|| FormatError::InvalidFormat("TAR padding overflow".to_string()))?;
        let next_pos = data_offset
            .checked_add(padded_size)
            .ok_or_else(|| FormatError::InvalidFormat("TAR next header overflow".to_string()))?;

        let typeflag = header[156];
        let payload = &tar[data_offset..data_end];

        match typeflag {
            b'x' => {
                let (p, s) = parse_pax_headers(payload);
                if p.is_some() {
                    pax_path = p;
                }
                if s.is_some() {
                    pax_size = s;
                }
                pos = next_pos;
                continue;
            }
            b'g' => {
                // Global PAX header: ignore safely.
                pos = next_pos;
                continue;
            }
            b'L' => {
                if size <= 16 * 1024 {
                    gnu_long_name = Some(cstr_from_tar(payload));
                }
                pos = next_pos;
                continue;
            }
            _ => {}
        }

        let base_name = cstr_from_tar(&header[0..100]);
        let prefix = if &header[257..262] == b"ustar" {
            cstr_from_tar(&header[345..500])
        } else {
            String::new()
        };
        let raw_name = if let Some(p) = pax_path.take() {
            let _ = gnu_long_name.take();
            p
        } else if let Some(l) = gnu_long_name.take() {
            l
        } else if !prefix.is_empty() {
            format!("{prefix}/{base_name}")
        } else {
            base_name
        };

        // Advance before inspecting so skips always move forward.
        pos = next_pos;

        if is_ignored_archive_entry(&raw_name) {
            continue;
        }
        let clean = normalize_archive_entry_name(&raw_name)?;
        if typeflag == b'5' || clean.is_empty() {
            continue;
        }
        // Only read regular files (0 or '0'); safely skip symlinks, hardlinks, devices.
        if typeflag != b'0' && typeflag != 0 {
            continue;
        }

        if comic_info.is_none() && is_comic_info_name(&clean) {
            if raw_size <= MAX_XML_BYTES {
                comic_info = Some(TarEntryMeta {
                    name: clean,
                    data_offset,
                    size,
                    mime: None,
                    is_comic_info: true,
                });
            }
            continue;
        }
        if let Some(mime) = image_mime_for_name(&clean) {
            if raw_size > MAX_IMAGE_BYTES {
                return Err(FormatError::InvalidFormat(format!(
                    "CBT image `{clean}` exceeds {MAX_IMAGE_BYTES} bytes"
                )));
            }
            pages.push(TarEntryMeta {
                name: clean,
                data_offset,
                size,
                mime: Some(mime),
                is_comic_info: false,
            });
        }
    }

    pages.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    Ok((comic_info, pages))
}

fn read_tar_slice(tar: &[u8], entry: &TarEntryMeta) -> Result<Vec<u8>> {
    let end = entry
        .data_offset
        .checked_add(entry.size)
        .ok_or_else(|| FormatError::InvalidFormat("TAR slice overflow".to_string()))?;
    let slice = tar
        .get(entry.data_offset..end)
        .ok_or_else(|| FormatError::InvalidFormat("truncated TAR entry".to_string()))?;
    Ok(slice.to_vec())
}

fn inspect_cbt_bytes(bytes: &[u8]) -> Result<ComicArchiveManifest> {
    let tar = maybe_decompress_gzip(bytes)?;
    let (ci_entry, pages) = scan_tar_entries(&tar)?;
    let info = match ci_entry {
        Some(ref e) if e.is_comic_info => {
            read_tar_slice(&tar, e)
                .map(|raw| parse_comic_info_xml(&raw))
                .unwrap_or_default()
        }
        _ => ComicInfoMetadata::default(),
    };
    let pages_raw = pages
        .into_iter()
        .map(|p| {
            let end = p.data_offset.saturating_add(p.size).min(tar.len());
            let dims = tar
                .get(p.data_offset..end)
                .and_then(sniff_image_dimensions);
            (p.name, p.mime.unwrap_or("application/octet-stream"), dims)
        })
        .collect();
    Ok(build_manifest("CBT", info, pages_raw))
}

fn extract_cbt_page_bytes(bytes: &[u8], page_index: usize) -> Result<(String, Vec<u8>)> {
    let tar = maybe_decompress_gzip(bytes)?;
    let (_ci, pages) = scan_tar_entries(&tar)?;
    let entry = pages.get(page_index).ok_or_else(|| {
        FormatError::InvalidArgument(format!(
            "CBT page index {page_index} out of range (page_count={})",
            pages.len()
        ))
    })?;
    let data = read_tar_slice(&tar, entry)?;
    Ok((
        entry.mime.unwrap_or("application/octet-stream").to_string(),
        data,
    ))
}

/// Fast cover extraction from a CBT (TAR or gzipped TAR) archive.
/// Honors `ComicInfo.xml` `FrontCover` when declared, else page 0.
pub fn extract_cbt_cover(bytes: &[u8]) -> Option<(String, Vec<u8>)> {
    let tar = maybe_decompress_gzip(bytes).ok()?;
    let (ci_entry, pages) = scan_tar_entries(&tar).ok()?;
    if pages.is_empty() {
        return None;
    }
    let info = ci_entry
        .as_ref()
        .and_then(|e| read_tar_slice(&tar, e).ok())
        .map(|raw| parse_comic_info_xml(&raw))
        .unwrap_or_default();
    let idx = choose_cover_index(&info, pages.len())?;
    let entry = pages.get(idx)?;
    let data = read_tar_slice(&tar, entry).ok()?;
    Some((
        entry.mime.unwrap_or("application/octet-stream").to_string(),
        data,
    ))
}

/// Parses a CBT (TAR or `.tar.gz`) comic archive into a canonical [`Document`].
pub fn parse_cbt_bytes(
    bytes: &[u8],
    source_name: &str,
    ocr_hook: Option<&dyn OcrHook>,
) -> Result<Document> {
    let tar = maybe_decompress_gzip(bytes)?;
    let (ci_entry, pages) = scan_tar_entries(&tar)?;
    if pages.is_empty() {
        return Err(FormatError::EmptyDocument(format!(
            "CBT `{source_name}` contains no image pages"
        )));
    }
    let info = ci_entry
        .as_ref()
        .and_then(|e| read_tar_slice(&tar, e).ok())
        .map(|raw| parse_comic_info_xml(&raw))
        .unwrap_or_default();
    let cover_image = choose_cover_index(&info, pages.len())
        .and_then(|idx| pages.get(idx))
        .and_then(|entry| {
            let data = read_tar_slice(&tar, entry).ok()?;
            Some((
                entry.mime.unwrap_or("application/octet-stream").to_string(),
                data,
            ))
        });
    let page_names: Vec<(String, &'static str)> = pages
        .iter()
        .map(|p| (p.name.clone(), p.mime.unwrap_or("application/octet-stream")))
        .collect();
    build_comic_document("CBT", "cbt", source_name, info, &page_names, cover_image, bytes, ocr_hook)
}

// ---------------------------------------------------------------------------
// CBR / CB7: safe bounded external tool invocation (no shell interpolation)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum ExternalToolKind {
    Unrar,
    SevenZip,
    Bsdtar,
}

struct ExternalTool {
    kind: ExternalToolKind,
    path: PathBuf,
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|m| (m.permissions().mode() & 0o111) != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_external_tool(candidates: &[(&str, ExternalToolKind)]) -> Option<ExternalTool> {
    let path_var = std::env::var_os("PATH")?;
    for (bin, kind) in candidates {
        for dir in std::env::split_paths(&path_var) {
            let full = dir.join(bin);
            if is_executable_file(&full) {
                return Some(ExternalTool {
                    kind: *kind,
                    path: full,
                });
            }
            #[cfg(windows)]
            {
                let exe = dir.join(format!("{bin}.exe"));
                if is_executable_file(&exe) {
                    return Some(ExternalTool {
                        kind: *kind,
                        path: exe,
                    });
                }
            }
        }
    }
    None
}

fn resolve_tool_for_format(format: &str) -> Result<ExternalTool> {
    match format {
        "CBR" => find_external_tool(&[
            ("unrar", ExternalToolKind::Unrar),
            ("7z", ExternalToolKind::SevenZip),
            ("7zz", ExternalToolKind::SevenZip),
            ("bsdtar", ExternalToolKind::Bsdtar),
        ])
        .ok_or_else(|| {
            FormatError::UnsupportedFormat(
                "CBR archive requires one of the following external tools on PATH: unrar, 7z, 7zz, bsdtar".to_string(),
            )
        }),
        "CB7" => find_external_tool(&[
            ("7z", ExternalToolKind::SevenZip),
            ("7zz", ExternalToolKind::SevenZip),
            ("bsdtar", ExternalToolKind::Bsdtar),
        ])
        .ok_or_else(|| {
            FormatError::UnsupportedFormat(
                "CB7 archive requires one of the following external tools on PATH: 7z, 7zz, bsdtar".to_string(),
            )
        }),
        other => Err(FormatError::UnsupportedFormat(format!(
            "unsupported external comic format `{other}`"
        ))),
    }
}

fn run_command_bounded(cmd: &mut Command, limit: u64, context: &str) -> Result<Vec<u8>> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        FormatError::InvalidFormat(format!("failed to invoke tool for {context}: {e}"))
    })?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| FormatError::InvalidFormat(format!("missing stdout pipe for {context}")))?;
    let mut buf = Vec::new();
    let read_res = stdout.by_ref().take(limit + 1).read_to_end(&mut buf);
    if buf.len() as u64 > limit {
        drop(stdout);
        let _ = child.kill();
        let _ = child.wait();
        return Err(FormatError::InvalidFormat(format!(
            "{context} output exceeded {limit} bytes"
        )));
    }
    drop(stdout);
    let output = child.wait_with_output().map_err(|e| {
        FormatError::InvalidFormat(format!("failed waiting for tool during {context}: {e}"))
    })?;
    read_res?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        return Err(FormatError::InvalidFormat(format!(
            "{context} failed (exit {:?}): {msg}",
            output.status.code()
        )));
    }
    Ok(buf)
}

fn parse_7z_slt_listing(stdout: &[u8]) -> Vec<(String, bool)> {
    let text = String::from_utf8_lossy(stdout);
    let mut entries = Vec::new();
    let mut in_entries = false;
    let mut current_path: Option<String> = None;
    let mut current_is_dir = false;

    let flush = |entries: &mut Vec<(String, bool)>,
                 current_path: &mut Option<String>,
                 current_is_dir: &mut bool| {
        if let Some(p) = current_path.take() {
            entries.push((p, *current_is_dir));
        }
        *current_is_dir = false;
    };

    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line == "----------" {
            in_entries = true;
            flush(&mut entries, &mut current_path, &mut current_is_dir);
            continue;
        }
        if !in_entries {
            continue;
        }
        if line.is_empty() {
            flush(&mut entries, &mut current_path, &mut current_is_dir);
            continue;
        }
        if let Some(val) = line.strip_prefix("Path = ") {
            current_path = Some(val.to_string());
        } else if let Some(val) = line.strip_prefix("Folder = ") {
            if val.trim() == "+" {
                current_is_dir = true;
            }
        } else if let Some(val) = line.strip_prefix("Attributes = ")
            && val.starts_with('D') {
                current_is_dir = true;
            }
    }
    flush(&mut entries, &mut current_path, &mut current_is_dir);
    entries
}

fn list_external_archive(
    tool: &ExternalTool,
    archive_path: &Path,
) -> Result<CollectedComicEntries> {
    let mut cmd = Command::new(&tool.path);
    match tool.kind {
        ExternalToolKind::Unrar => {
            cmd.arg("lb").arg("-p-").arg("--").arg(archive_path);
        }
        ExternalToolKind::SevenZip => {
            cmd.arg("l").arg("-slt").arg("-bd").arg("-p").arg("--").arg(archive_path);
        }
        ExternalToolKind::Bsdtar => {
            cmd.arg("-tf").arg(archive_path);
        }
    }
    let stdout = run_command_bounded(&mut cmd, MAX_XML_BYTES * 2, "comic archive listing")?;
    let raw_entries: Vec<(String, bool)> = match tool.kind {
        ExternalToolKind::SevenZip => parse_7z_slt_listing(&stdout),
        ExternalToolKind::Unrar | ExternalToolKind::Bsdtar => String::from_utf8_lossy(&stdout)
            .lines()
            .map(|l| l.trim_end_matches('\r'))
            .filter(|l| !l.is_empty())
            .map(|l| {
                let is_dir = l.ends_with('/') || l.ends_with('\\');
                (l.to_string(), is_dir)
            })
            .collect(),
    };

    let mut comic_info_name = None;
    let mut pages = Vec::new();
    for (raw_name, is_dir) in raw_entries {
        if is_ignored_archive_entry(&raw_name) {
            continue;
        }
        let clean = normalize_archive_entry_name(&raw_name)?;
        if is_dir || clean.is_empty() {
            continue;
        }
        if comic_info_name.is_none() && is_comic_info_name(&clean) {
            comic_info_name = Some(raw_name);
            continue;
        }
        if let Some(mime) = image_mime_for_name(&clean) {
            pages.push((raw_name, mime));
        }
    }
    pages.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    Ok((comic_info_name, pages))
}

fn extract_external_entry(
    tool: &ExternalTool,
    archive_path: &Path,
    entry_name: &str,
    limit: u64,
) -> Result<Vec<u8>> {
    validate_archive_entry_name(entry_name)?;
    let mut cmd = Command::new(&tool.path);
    match tool.kind {
        ExternalToolKind::Unrar => {
            cmd.arg("p")
                .arg("-inul")
                .arg("-p-")
                .arg("--")
                .arg(archive_path)
                .arg(entry_name);
        }
        ExternalToolKind::SevenZip => {
            cmd.arg("e")
                .arg("-so")
                .arg("-bd")
                .arg("-p")
                .arg("--")
                .arg(archive_path)
                .arg(entry_name);
        }
        ExternalToolKind::Bsdtar => {
            cmd.arg("-xOf").arg(archive_path).arg(entry_name);
        }
    }
    run_command_bounded(&mut cmd, limit, &format!("extract `{entry_name}`"))
}

struct ScopedTempFile {
    path: PathBuf,
}

impl ScopedTempFile {
    fn write_bytes(ext: &str, bytes: &[u8]) -> Result<Self> {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..32 {
            let seq = TEMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
            let path = dir.join(format!("calibre-comic-{pid}-{seq}.{ext}"));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut f) => {
                    use std::io::Write;
                    if let Err(e) = f.write_all(bytes) {
                        let _ = std::fs::remove_file(&path);
                        return Err(FormatError::Io(e));
                    }
                    return Ok(Self { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(FormatError::Io(e)),
            }
        }
        Err(FormatError::InvalidFormat(
            "failed to allocate temporary file for comic archive".to_string(),
        ))
    }
}

impl Drop for ScopedTempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn inspect_external_archive(format: &str, path: &Path) -> Result<ComicArchiveManifest> {
    let tool = resolve_tool_for_format(format)?;
    let (ci_name, pages) = list_external_archive(&tool, path)?;
    let info = match ci_name {
        Some(name) => extract_external_entry(&tool, path, &name, MAX_XML_BYTES)
            .map(|raw| parse_comic_info_xml(&raw))
            .unwrap_or_default(),
        None => ComicInfoMetadata::default(),
    };
    let mut pages_raw = Vec::with_capacity(pages.len());
    for (name, mime) in pages {
        let dims = extract_external_entry(&tool, path, &name, HEADER_SNIFF_INITIAL_BYTES)
            .ok()
            .and_then(|head| sniff_image_dimensions(&head));
        pages_raw.push((name, mime, dims));
    }
    Ok(build_manifest(format, info, pages_raw))
}

fn extract_external_page(
    format: &str,
    path: &Path,
    page_index: usize,
) -> Result<(String, Vec<u8>)> {
    let tool = resolve_tool_for_format(format)?;
    let (_ci, pages) = list_external_archive(&tool, path)?;
    let (name, mime) = pages.get(page_index).ok_or_else(|| {
        FormatError::InvalidArgument(format!(
            "{format} page index {page_index} out of range (page_count={})",
            pages.len()
        ))
    })?;
    let data = extract_external_entry(&tool, path, name, MAX_IMAGE_BYTES)?;
    Ok(((*mime).to_string(), data))
}

fn extract_external_cover(format: &str, path: &Path) -> Option<(String, Vec<u8>)> {
    let tool = resolve_tool_for_format(format).ok()?;
    let (ci_name, pages) = list_external_archive(&tool, path).ok()?;
    if pages.is_empty() {
        return None;
    }
    let info = ci_name
        .and_then(|name| extract_external_entry(&tool, path, &name, MAX_XML_BYTES).ok())
        .map(|raw| parse_comic_info_xml(&raw))
        .unwrap_or_default();
    let idx = choose_cover_index(&info, pages.len())?;
    let (name, mime) = pages.get(idx)?;
    let data = extract_external_entry(&tool, path, name, MAX_IMAGE_BYTES).ok()?;
    Some(((*mime).to_string(), data))
}

fn parse_external_bytes(
    format: &str,
    id_prefix: &str,
    ext: &str,
    bytes: &[u8],
    source_name: &str,
    ocr_hook: Option<&dyn OcrHook>,
) -> Result<Document> {
    let tool = resolve_tool_for_format(format)?;
    let tmp = ScopedTempFile::write_bytes(ext, bytes)?;
    let (ci_name, pages) = list_external_archive(&tool, &tmp.path)?;
    if pages.is_empty() {
        return Err(FormatError::EmptyDocument(format!(
            "{format} `{source_name}` contains no image pages"
        )));
    }
    let info = ci_name
        .and_then(|name| extract_external_entry(&tool, &tmp.path, &name, MAX_XML_BYTES).ok())
        .map(|raw| parse_comic_info_xml(&raw))
        .unwrap_or_default();
    let cover_image = choose_cover_index(&info, pages.len())
        .and_then(|idx| pages.get(idx))
        .and_then(|(name, mime)| {
            let data = extract_external_entry(&tool, &tmp.path, name, MAX_IMAGE_BYTES).ok()?;
            Some(((*mime).to_string(), data))
        });
    build_comic_document(
        format,
        id_prefix,
        source_name,
        info,
        &pages,
        cover_image,
        bytes,
        ocr_hook,
    )
}

pub fn parse_cbr_bytes(
    bytes: &[u8],
    source_name: &str,
    ocr_hook: Option<&dyn OcrHook>,
) -> Result<Document> {
    parse_external_bytes("CBR", "cbr", "cbr", bytes, source_name, ocr_hook)
}

pub fn extract_cbr_cover(bytes: &[u8]) -> Option<(String, Vec<u8>)> {
    let _ = resolve_tool_for_format("CBR").ok()?;
    let tmp = ScopedTempFile::write_bytes("cbr", bytes).ok()?;
    extract_external_cover("CBR", &tmp.path)
}

pub fn parse_cb7_bytes(
    bytes: &[u8],
    source_name: &str,
    ocr_hook: Option<&dyn OcrHook>,
) -> Result<Document> {
    parse_external_bytes("CB7", "cb7", "cb7", bytes, source_name, ocr_hook)
}

pub fn extract_cb7_cover(bytes: &[u8]) -> Option<(String, Vec<u8>)> {
    let _ = resolve_tool_for_format("CB7").ok()?;
    let tmp = ScopedTempFile::write_bytes("cb7", bytes).ok()?;
    extract_external_cover("CB7", &tmp.path)
}

// ---------------------------------------------------------------------------
// Unified public manifest & streaming API
// ---------------------------------------------------------------------------

fn detect_comic_format_for_path(path: &Path) -> Result<BookFormat> {
    if let Some(ext) = path.extension().and_then(|e| e.to_str())
        && let Some(fmt @ (BookFormat::Cbz | BookFormat::Cbt | BookFormat::Cbr | BookFormat::Cb7)) = BookFormat::from_extension(ext) {
            return Ok(fmt);
        }
    let mut head = [0u8; 512];
    let mut f = std::fs::File::open(path)?;
    let n = f.read(&mut head)?;
    let slice = &head[..n];
    if is_rar_magic(slice) {
        Ok(BookFormat::Cbr)
    } else if is_7z_magic(slice) {
        Ok(BookFormat::Cb7)
    } else if is_tar_magic(slice) || is_gzip_magic(slice) {
        Ok(BookFormat::Cbt)
    } else if slice.starts_with(b"PK\x03\x04") {
        Ok(BookFormat::Cbz)
    } else {
        Err(FormatError::UnsupportedFormat(
            path.display().to_string(),
        ))
    }
}

/// Inspects a `CBZ`, `CBT`, `CBR`, or `CB7` comic archive and returns its full
/// manifest including `ComicInfo.xml` v2.1 metadata, reading direction, and
/// header-sniffed page dimensions.
pub fn inspect_comic_archive(path: &Path) -> Result<ComicArchiveManifest> {
    match detect_comic_format_for_path(path)? {
        BookFormat::Cbz => {
            let bytes = std::fs::read(path)?;
            inspect_cbz_bytes(&bytes)
        }
        BookFormat::Cbt => {
            let bytes = std::fs::read(path)?;
            inspect_cbt_bytes(&bytes)
        }
        BookFormat::Cbr => inspect_external_archive("CBR", path),
        BookFormat::Cb7 => inspect_external_archive("CB7", path),
        other => Err(FormatError::UnsupportedFormat(other.as_str().to_string())),
    }
}

/// Extracts a single naturally-ordered page `(mime_type, image_bytes)` from a
/// `CBZ`, `CBT`, `CBR`, or `CB7` archive.
pub fn extract_comic_page(path: &Path, page_index: usize) -> Result<(String, Vec<u8>)> {
    match detect_comic_format_for_path(path)? {
        BookFormat::Cbz => {
            let bytes = std::fs::read(path)?;
            extract_cbz_page_bytes(&bytes, page_index)
        }
        BookFormat::Cbt => {
            let bytes = std::fs::read(path)?;
            extract_cbt_page_bytes(&bytes, page_index)
        }
        BookFormat::Cbr => extract_external_page("CBR", path, page_index),
        BookFormat::Cb7 => extract_external_page("CB7", path, page_index),
        other => Err(FormatError::UnsupportedFormat(other.as_str().to_string())),
    }
}

/// Extracts the cover image `(mime_type, image_bytes)` from a comic archive,
/// honoring `ComicInfo.xml` `FrontCover` when declared, else falling back to page 0.
pub fn extract_comic_cover(path: &Path) -> Option<(String, Vec<u8>)> {
    match detect_comic_format_for_path(path).ok()? {
        BookFormat::Cbz => {
            let bytes = std::fs::read(path).ok()?;
            crate::formats::cbz::extract_cbz_cover(&bytes)
        }
        BookFormat::Cbt => {
            let bytes = std::fs::read(path).ok()?;
            extract_cbt_cover(&bytes)
        }
        BookFormat::Cbr => extract_external_cover("CBR", path),
        BookFormat::Cb7 => extract_external_cover("CB7", path),
        _ => None,
    }
}
