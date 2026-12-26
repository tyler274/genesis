//! Pure-Rust MP4/M4B chapter parser and fuzzy DP Whispersync aligner.
//!
//! Provides:
//! - Zero-subprocess ISO BMFF (`moov` -> `mvhd`, Nero `udta/chpl`, QuickTime text
//!   chapter track `trak` + `tref/chap` + `stts`/`stsc`/`stco`/`co64`/`stsz`) parser.
//! - Monotonic DP chapter aligner matching [`genesis_formats::Document`] chapters
//!   against [`M4bMetadata`] chapters by normalized title similarity and
//!   proportional duration.
//! - Word-level fuzzy monotonic DP transcript aligner (exact or banded) mapping
//!   timed ASR words (`TimedWord`) to exact `Chapter`/`Block` UTF-8/UTF-16 offsets,
//!   with per-span confidence scores, drift detection, and checksum-sealed
//!   [`ReadAlongBundle`] generation.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use genesis_formats::{
    BlockKind, Chapter, Document, ReadAlongBundle, ReadAlongInterval, ReadAlongPassage,
    ReadAlongPassageKind, utf8_to_utf16_offset,
};
use serde::{Deserialize, Serialize};

use crate::edition::Edition;
use crate::error::{ReaderError, Result};
use crate::repair::ChapterExpectation;

const MAX_BOX_READ_BYTES: u64 = 64 * 1024 * 1024;
const MAX_CHAPTER_COUNT: usize = 10_000;
const MAX_SAMPLE_TEXT_BYTES: usize = 65_536;
const FULL_DP_CELL_LIMIT: usize = 4_000_000;
const MIN_BAND_WIDTH: usize = 256;
const MAX_BAND_WIDTH: usize = 2048;

/// Source table from which M4B chapters were extracted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChapterSource {
    /// Nero `moov/udta/chpl` chapter list atom.
    NeroChpl,
    /// QuickTime text chapter track referenced via `tref/chap`.
    QuickTimeTrack,
    /// No embedded chapter list found.
    None,
}

/// Single chapter marker extracted from an MP4/M4B container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct M4bChapter {
    pub index: usize,
    pub title: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

impl M4bChapter {
    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

/// Container metadata and chapter list extracted read-only from an M4B/MP4 file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct M4bMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_ms: u64,
    pub chapters: Vec<M4bChapter>,
    pub chapter_source: ChapterSource,
    pub file_size_bytes: u64,
}

impl M4bMetadata {
    /// Converts extracted chapters into [`ChapterExpectation`] entries for offline repair.
    pub fn to_chapter_expectations(&self) -> Vec<ChapterExpectation> {
        self.chapters
            .iter()
            .map(|c| ChapterExpectation::new(c.title.clone(), c.duration_ms()))
            .collect()
    }
}

/// Opens an MP4/M4B file strictly read-only and parses duration, iTunes tags, and chapters
/// from ISO BMFF `moov` atoms (`mvhd`, Nero `udta/chpl`, and QuickTime `tref/chap` text tracks).
pub fn parse_m4b_chapters(path: &Path) -> Result<M4bMetadata> {
    let mut file = File::open(path)?;
    let file_size = file.metadata()?.len();
    parse_m4b_chapters_from_reader(&mut file, file_size)
}

/// Parses MP4/M4B duration, iTunes tags, and chapters from any seekable reader.
pub fn parse_m4b_chapters_from_reader<R: Read + Seek>(
    reader: &mut R,
    file_size: u64,
) -> Result<M4bMetadata> {
    let mut pos = 0u64;
    let mut moov_range: Option<(u64, u64)> = None;

    while let Some(hdr) = read_box_header(reader, pos, file_size)? {
        if hdr.kind == *b"moov" {
            moov_range = Some((hdr.payload_start, hdr.box_end));
            break;
        }
        pos = hdr.box_end;
    }

    let Some((moov_start, moov_end)) = moov_range else {
        return Err(ReaderError::InvalidTimeline(
            "MP4/M4B container missing `moov` atom".into(),
        ));
    };

    let mut duration_ms = 0u64;
    let mut chpl_chapters: Vec<RawChapter> = Vec::new();
    let mut tracks: Vec<TrackInfo> = Vec::new();
    let mut title: Option<String> = None;
    let mut artist: Option<String> = None;
    let mut album: Option<String> = None;

    let mut cur = moov_start;
    while let Some(hdr) = read_box_header(reader, cur, moov_end)? {
        match &hdr.kind {
            b"mvhd" => {
                if let Some(ms) = parse_mvhd(reader, &hdr)? {
                    duration_ms = ms;
                }
            }
            b"udta" => {
                let mut ucur = hdr.payload_start;
                while let Some(uhdr) = read_box_header(reader, ucur, hdr.box_end)? {
                    match &uhdr.kind {
                        b"chpl" => {
                            if let Ok(parsed) = parse_chpl(reader, &uhdr)
                                && !parsed.is_empty()
                            {
                                chpl_chapters = parsed;
                            }
                        }
                        b"meta" => {
                            parse_meta_tags(
                                reader,
                                &uhdr,
                                &mut title,
                                &mut artist,
                                &mut album,
                            )?;
                        }
                        _ => {}
                    }
                    ucur = uhdr.box_end;
                }
            }
            b"meta" => {
                parse_meta_tags(reader, &hdr, &mut title, &mut artist, &mut album)?;
            }
            b"trak" => {
                if let Some(trak) = parse_trak(reader, &hdr)? {
                    tracks.push(trak);
                }
            }
            _ => {}
        }
        cur = hdr.box_end;
    }

    let qt_chapters = extract_quicktime_chapters(reader, file_size, &tracks, duration_ms)?;

    // Prefer QuickTime text track when present and at least as rich as Nero `chpl`
    // (QuickTime tracks do not truncate at 255 chapters or 255-byte titles).
    let (raw_chapters, chapter_source) = match (qt_chapters.is_empty(), chpl_chapters.is_empty()) {
        (false, true) => (qt_chapters, ChapterSource::QuickTimeTrack),
        (true, false) => (chpl_chapters, ChapterSource::NeroChpl),
        (false, false) => {
            if qt_chapters.len() >= chpl_chapters.len() {
                (qt_chapters, ChapterSource::QuickTimeTrack)
            } else {
                (chpl_chapters, ChapterSource::NeroChpl)
            }
        }
        (true, true) => (Vec::new(), ChapterSource::None),
    };

    let chapters = finalize_chapters(raw_chapters, duration_ms);

    // If `mvhd` reported 0 but chapters have an end timestamp, infer container duration.
    let final_duration_ms = if duration_ms > 0 {
        duration_ms
    } else {
        chapters.last().map(|c| c.end_ms).unwrap_or(0)
    };

    Ok(M4bMetadata {
        title,
        artist,
        album,
        duration_ms: final_duration_ms,
        chapters,
        chapter_source,
        file_size_bytes: file_size,
    })
}

#[derive(Debug, Clone, Copy)]
struct BoxHeader {
    kind: [u8; 4],
    payload_start: u64,
    box_end: u64,
}

impl BoxHeader {
    fn payload_len(&self) -> u64 {
        self.box_end.saturating_sub(self.payload_start)
    }
}

fn read_box_header<R: Read + Seek>(
    reader: &mut R,
    pos: u64,
    parent_end: u64,
) -> Result<Option<BoxHeader>> {
    if pos + 8 > parent_end {
        return Ok(None);
    }
    reader.seek(SeekFrom::Start(pos))?;
    let mut buf = [0u8; 8];
    if reader.read(&mut buf)? < 8 {
        return Ok(None);
    }
    let size32 = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as u64;
    let kind = [buf[4], buf[5], buf[6], buf[7]];

    let (box_size, header_len) = if size32 == 1 {
        if pos + 16 > parent_end {
            return Ok(None);
        }
        let mut ext = [0u8; 8];
        reader.read_exact(&mut ext)?;
        (u64::from_be_bytes(ext), 16u64)
    } else if size32 == 0 {
        (parent_end.saturating_sub(pos), 8u64)
    } else {
        (size32, 8u64)
    };

    if box_size < header_len {
        return Ok(None);
    }
    let box_end = pos.saturating_add(box_size);
    if box_end > parent_end {
        return Ok(None);
    }
    Ok(Some(BoxHeader {
        kind,
        payload_start: pos + header_len,
        box_end,
    }))
}

fn read_box_bytes<R: Read + Seek>(reader: &mut R, hdr: &BoxHeader) -> Result<Option<Vec<u8>>> {
    let len = hdr.payload_len();
    if len > MAX_BOX_READ_BYTES {
        return Ok(None);
    }
    reader.seek(SeekFrom::Start(hdr.payload_start))?;
    let mut data = vec![0u8; len as usize];
    reader.read_exact(&mut data)?;
    Ok(Some(data))
}

fn ticks_to_ms(ticks: u64, timescale: u32) -> u64 {
    if timescale == 0 {
        return 0;
    }
    let ts = timescale as u128;
    (((ticks as u128) * 1000 + ts / 2) / ts) as u64
}

fn parse_mvhd<R: Read + Seek>(reader: &mut R, hdr: &BoxHeader) -> Result<Option<u64>> {
    let Some(data) = read_box_bytes(reader, hdr)? else {
        return Ok(None);
    };
    if data.len() < 20 {
        return Ok(None);
    }
    let version = data[0];
    if version == 0 {
        let timescale = read_u32_be(&data, 12).unwrap_or(0);
        let duration = read_u32_be(&data, 16).unwrap_or(0) as u64;
        Ok(Some(ticks_to_ms(duration, timescale)))
    } else if version == 1 && data.len() >= 32 {
        let timescale = read_u32_be(&data, 20).unwrap_or(0);
        let duration = read_u64_be(&data, 24).unwrap_or(0);
        Ok(Some(ticks_to_ms(duration, timescale)))
    } else {
        Ok(None)
    }
}

#[derive(Debug, Clone)]
struct RawChapter {
    title: String,
    start_ms: u64,
    end_ms: Option<u64>,
}

fn finalize_chapters(raw: Vec<RawChapter>, total_duration_ms: u64) -> Vec<M4bChapter> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(raw.len());
    for (idx, item) in raw.iter().enumerate() {
        let next_start = raw.get(idx + 1).map(|n| n.start_ms);
        let end_ms = item
            .end_ms
            .or(next_start)
            .or((total_duration_ms > item.start_ms).then_some(total_duration_ms))
            .unwrap_or(item.start_ms)
            .max(item.start_ms);
        out.push(M4bChapter {
            index: idx,
            title: item.title.clone(),
            start_ms: item.start_ms,
            end_ms,
        });
    }
    out
}

fn parse_chpl<R: Read + Seek>(reader: &mut R, hdr: &BoxHeader) -> Result<Vec<RawChapter>> {
    let Some(data) = read_box_bytes(reader, hdr)? else {
        return Ok(Vec::new());
    };
    if data.len() < 5 {
        return Ok(Vec::new());
    }
    let version = data[0];
    let mut offset = if version == 1 {
        // FullBox (4) + reserved (4) + count (1)
        if data.len() < 9 {
            return Ok(Vec::new());
        }
        8usize
    } else {
        // FullBox (4) + count (1)
        4usize
    };

    let count = data[offset] as usize;
    offset += 1;

    let mut chapters = Vec::with_capacity(count.min(MAX_CHAPTER_COUNT));
    for _ in 0..count.min(MAX_CHAPTER_COUNT) {
        if offset + 9 > data.len() {
            break;
        }
        let start_100ns = read_u64_be(&data, offset).unwrap_or(0);
        offset += 8;
        let title_len = data[offset] as usize;
        offset += 1;
        if offset + title_len > data.len() {
            break;
        }
        let title_bytes = &data[offset..offset + title_len];
        offset += title_len;
        let title = decode_text_bytes(title_bytes);
        let start_ms = (start_100ns.saturating_add(5_000)) / 10_000;
        chapters.push(RawChapter {
            title,
            start_ms,
            end_ms: None,
        });
    }

    chapters.sort_by_key(|c| c.start_ms);
    Ok(chapters)
}

fn parse_meta_tags<R: Read + Seek>(
    reader: &mut R,
    meta_hdr: &BoxHeader,
    title: &mut Option<String>,
    artist: &mut Option<String>,
    album: &mut Option<String>,
) -> Result<()> {
    let Some(data) = read_box_bytes(reader, meta_hdr)? else {
        return Ok(());
    };
    if data.len() < 8 {
        return Ok(());
    }
    // `meta` is normally a FullBox (4-byte version+flags), though older QuickTime files omit them.
    let child_start = if data.len() >= 12 && (&data[8..12] == b"hdlr" || &data[8..12] == b"ilst") {
        4u64
    } else if &data[4..8] == b"hdlr" || &data[4..8] == b"ilst" {
        0u64
    } else {
        4u64
    };
    let len = data.len() as u64;
    let mut cur = Cursor::new(data);
    let mut pos = child_start;
    while let Some(hdr) = read_box_header(&mut cur, pos, len)? {
        if hdr.kind == *b"ilst" {
            let mut icur = hdr.payload_start;
            while let Some(item) = read_box_header(&mut cur, icur, hdr.box_end)? {
                let target = match &item.kind {
                    b"\xa9nam" => Some(&mut *title),
                    b"\xa9ART" => Some(&mut *artist),
                    b"aART" if artist.is_none() => Some(&mut *artist),
                    b"\xa9alb" => Some(&mut *album),
                    _ => None,
                };
                if let Some(slot) = target
                    && slot.is_none()
                    && let Some(val) = parse_ilst_text_value(&mut cur, &item)?
                {
                    *slot = Some(val);
                }
                icur = item.box_end;
            }
        }
        pos = hdr.box_end;
    }
    Ok(())
}

fn parse_ilst_text_value<R: Read + Seek>(
    reader: &mut R,
    item_hdr: &BoxHeader,
) -> Result<Option<String>> {
    let mut pos = item_hdr.payload_start;
    while let Some(sub) = read_box_header(reader, pos, item_hdr.box_end)? {
        if sub.kind == *b"data" {
            let Some(bytes) = read_box_bytes(reader, &sub)? else {
                return Ok(None);
            };
            // `data` atom: type(4) + locale(4) + value bytes
            if bytes.len() <= 8 {
                return Ok(None);
            }
            let type_indicator = read_u32_be(&bytes, 0).unwrap_or(0);
            let value_bytes = &bytes[8..];
            let text = match type_indicator {
                1 | 0 => String::from_utf8_lossy(value_bytes).trim().to_string(),
                2 => decode_utf16_be(value_bytes).trim().to_string(),
                _ => String::from_utf8_lossy(value_bytes).trim().to_string(),
            };
            if !text.is_empty() {
                return Ok(Some(text));
            }
        }
        pos = sub.box_end;
    }
    Ok(None)
}

#[derive(Debug, Default)]
struct TrackInfo {
    track_id: Option<u32>,
    chap_refs: Vec<u32>,
    timescale: u32,
    duration: u64,
    handler_type: [u8; 4],
    stts: Vec<(u32, u32)>,
    stsc: Vec<StscEntry>,
    chunk_offsets: Vec<u64>,
    default_sample_size: u32,
    sample_sizes: Vec<u32>,
    sample_count: usize,
}

#[derive(Debug, Clone, Copy)]
struct StscEntry {
    first_chunk: u32,
    samples_per_chunk: u32,
}

fn parse_trak<R: Read + Seek>(reader: &mut R, hdr: &BoxHeader) -> Result<Option<TrackInfo>> {
    let mut info = TrackInfo::default();
    let mut cur = hdr.payload_start;
    while let Some(child) = read_box_header(reader, cur, hdr.box_end)? {
        match &child.kind {
            b"tkhd" => {
                if let Some(data) = read_box_bytes(reader, &child)?
                    && data.len() >= 24
                {
                    info.track_id = if data[0] == 0 {
                        read_u32_be(&data, 12)
                    } else if data[0] == 1 && data.len() >= 28 {
                        read_u32_be(&data, 20)
                    } else {
                        None
                    };
                }
            }
            b"tref" => {
                let mut tcur = child.payload_start;
                while let Some(tchild) = read_box_header(reader, tcur, child.box_end)? {
                    if tchild.kind == *b"chap"
                        && let Some(data) = read_box_bytes(reader, &tchild)?
                    {
                        for chunk in data.as_chunks::<4>().0 {
                            info.chap_refs
                                .push(u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                        }
                    }
                    tcur = tchild.box_end;
                }
            }
            b"mdia" => parse_mdia(reader, &child, &mut info)?,
            _ => {}
        }
        cur = child.box_end;
    }
    Ok(Some(info))
}

fn parse_mdia<R: Read + Seek>(
    reader: &mut R,
    hdr: &BoxHeader,
    info: &mut TrackInfo,
) -> Result<()> {
    let mut cur = hdr.payload_start;
    while let Some(child) = read_box_header(reader, cur, hdr.box_end)? {
        match &child.kind {
            b"mdhd" => {
                if let Some(data) = read_box_bytes(reader, &child)?
                    && data.len() >= 20
                {
                    if data[0] == 0 {
                        info.timescale = read_u32_be(&data, 12).unwrap_or(0);
                        info.duration = read_u32_be(&data, 16).unwrap_or(0) as u64;
                    } else if data[0] == 1 && data.len() >= 32 {
                        info.timescale = read_u32_be(&data, 20).unwrap_or(0);
                        info.duration = read_u64_be(&data, 24).unwrap_or(0);
                    }
                }
            }
            b"hdlr" => {
                if let Some(data) = read_box_bytes(reader, &child)?
                    && data.len() >= 12
                {
                    info.handler_type = [data[8], data[9], data[10], data[11]];
                }
            }
            b"minf" => {
                let mut mcur = child.payload_start;
                while let Some(mchild) = read_box_header(reader, mcur, child.box_end)? {
                    if mchild.kind == *b"stbl" {
                        parse_stbl(reader, &mchild, info)?;
                    }
                    mcur = mchild.box_end;
                }
            }
            _ => {}
        }
        cur = child.box_end;
    }
    Ok(())
}

fn parse_stbl<R: Read + Seek>(
    reader: &mut R,
    hdr: &BoxHeader,
    info: &mut TrackInfo,
) -> Result<()> {
    let mut cur = hdr.payload_start;
    while let Some(child) = read_box_header(reader, cur, hdr.box_end)? {
        match &child.kind {
            b"stts" => {
                if let Some(data) = read_box_bytes(reader, &child)?
                    && data.len() >= 8
                {
                    let count = read_u32_be(&data, 4).unwrap_or(0) as usize;
                    let mut off = 8usize;
                    for _ in 0..count.min(MAX_CHAPTER_COUNT) {
                        if off + 8 > data.len() {
                            break;
                        }
                        let sc = read_u32_be(&data, off).unwrap_or(0);
                        let sd = read_u32_be(&data, off + 4).unwrap_or(0);
                        info.stts.push((sc, sd));
                        off += 8;
                    }
                }
            }
            b"stsc" => {
                if let Some(data) = read_box_bytes(reader, &child)?
                    && data.len() >= 8
                {
                    let count = read_u32_be(&data, 4).unwrap_or(0) as usize;
                    let mut off = 8usize;
                    for _ in 0..count.min(MAX_CHAPTER_COUNT) {
                        if off + 12 > data.len() {
                            break;
                        }
                        let first_chunk = read_u32_be(&data, off).unwrap_or(0);
                        let samples_per_chunk = read_u32_be(&data, off + 4).unwrap_or(0);
                        info.stsc.push(StscEntry {
                            first_chunk,
                            samples_per_chunk,
                        });
                        off += 12;
                    }
                }
            }
            b"stco" => {
                if let Some(data) = read_box_bytes(reader, &child)?
                    && data.len() >= 8
                {
                    let count = read_u32_be(&data, 4).unwrap_or(0) as usize;
                    let mut off = 8usize;
                    info.chunk_offsets.clear();
                    for _ in 0..count.min(MAX_CHAPTER_COUNT) {
                        if off + 4 > data.len() {
                            break;
                        }
                        info.chunk_offsets
                            .push(read_u32_be(&data, off).unwrap_or(0) as u64);
                        off += 4;
                    }
                }
            }
            b"co64" => {
                if let Some(data) = read_box_bytes(reader, &child)?
                    && data.len() >= 8
                {
                    let count = read_u32_be(&data, 4).unwrap_or(0) as usize;
                    let mut off = 8usize;
                    info.chunk_offsets.clear();
                    for _ in 0..count.min(MAX_CHAPTER_COUNT) {
                        if off + 8 > data.len() {
                            break;
                        }
                        info.chunk_offsets
                            .push(read_u64_be(&data, off).unwrap_or(0));
                        off += 8;
                    }
                }
            }
            b"stsz" => {
                if let Some(data) = read_box_bytes(reader, &child)?
                    && data.len() >= 12
                {
                    let default_sz = read_u32_be(&data, 4).unwrap_or(0);
                    let count = read_u32_be(&data, 8).unwrap_or(0) as usize;
                    info.default_sample_size = default_sz;
                    info.sample_count = count;
                    info.sample_sizes.clear();
                    if default_sz == 0 {
                        let mut off = 12usize;
                        for _ in 0..count.min(MAX_CHAPTER_COUNT) {
                            if off + 4 > data.len() {
                                break;
                            }
                            info.sample_sizes
                                .push(read_u32_be(&data, off).unwrap_or(0));
                            off += 4;
                        }
                    }
                }
            }
            _ => {}
        }
        cur = child.box_end;
    }
    Ok(())
}

fn extract_quicktime_chapters<R: Read + Seek>(
    reader: &mut R,
    file_size: u64,
    tracks: &[TrackInfo],
    mvhd_duration_ms: u64,
) -> Result<Vec<RawChapter>> {
    let referenced: HashSet<u32> = tracks
        .iter()
        .flat_map(|t| t.chap_refs.iter().copied())
        .collect();

    // First look for tracks explicitly referenced by `tref/chap`.
    for trak in tracks {
        if let Some(id) = trak.track_id
            && referenced.contains(&id)
        {
            let chapters = read_track_text_chapters(reader, file_size, trak, mvhd_duration_ms)?;
            if !chapters.is_empty() {
                return Ok(chapters);
            }
        }
    }

    // Fallback: a standalone `text` handler track if no `tref/chap` pointer exists.
    if referenced.is_empty() {
        for trak in tracks {
            if trak.handler_type == *b"text" {
                let chapters = read_track_text_chapters(reader, file_size, trak, mvhd_duration_ms)?;
                if !chapters.is_empty() {
                    return Ok(chapters);
                }
            }
        }
    }

    Ok(Vec::new())
}

fn read_track_text_chapters<R: Read + Seek>(
    reader: &mut R,
    file_size: u64,
    trak: &TrackInfo,
    mvhd_duration_ms: u64,
) -> Result<Vec<RawChapter>> {
    if trak.timescale == 0
        || trak.sample_count == 0
        || trak.chunk_offsets.is_empty()
        || trak.stsc.is_empty()
    {
        return Ok(Vec::new());
    }

    let sample_count = trak.sample_count.min(MAX_CHAPTER_COUNT);

    // Expand STTS sample deltas into (start_ticks, delta_ticks).
    let mut timings: Vec<(u64, u64)> = Vec::with_capacity(sample_count);
    let mut tick_cursor = 0u64;
    for &(cnt, delta) in &trak.stts {
        for _ in 0..cnt {
            if timings.len() >= sample_count {
                break;
            }
            timings.push((tick_cursor, delta as u64));
            tick_cursor = tick_cursor.saturating_add(delta as u64);
        }
        if timings.len() >= sample_count {
            break;
        }
    }

    // Walk chunks via `stsc` and read each sample's text payload from `stco`/`co64`.
    let mut chapters = Vec::with_capacity(sample_count);
    let mut sample_idx = 0usize;

    for (chunk_zero_idx, &chunk_offset) in trak.chunk_offsets.iter().enumerate() {
        if sample_idx >= sample_count {
            break;
        }
        let chunk_one_based = (chunk_zero_idx + 1) as u32;
        let samples_in_chunk = samples_per_chunk(&trak.stsc, chunk_one_based);
        let mut in_chunk_offset = chunk_offset;

        for _ in 0..samples_in_chunk {
            if sample_idx >= sample_count {
                break;
            }
            let sample_size = if trak.default_sample_size > 0 {
                trak.default_sample_size as usize
            } else {
                trak.sample_sizes.get(sample_idx).copied().unwrap_or(0) as usize
            };

            let title = if sample_size >= 2
                && in_chunk_offset.saturating_add(sample_size as u64) <= file_size
            {
                let to_read = sample_size.min(MAX_SAMPLE_TEXT_BYTES);
                reader.seek(SeekFrom::Start(in_chunk_offset))?;
                let mut buf = vec![0u8; to_read];
                reader.read_exact(&mut buf)?;
                let text_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
                let end = (2 + text_len).min(buf.len());
                decode_text_bytes(&buf[2..end])
            } else {
                String::new()
            };

            let (start_ms, end_ms) = if let Some(&(start_ticks, delta_ticks)) =
                timings.get(sample_idx)
            {
                let s = ticks_to_ms(start_ticks, trak.timescale);
                let e = ticks_to_ms(start_ticks.saturating_add(delta_ticks), trak.timescale);
                (s, Some(e.max(s)))
            } else {
                let fallback_end = if trak.duration > 0 {
                    ticks_to_ms(trak.duration, trak.timescale)
                } else {
                    mvhd_duration_ms
                };
                (0, (fallback_end > 0).then_some(fallback_end))
            };

            chapters.push(RawChapter {
                title,
                start_ms,
                end_ms,
            });
            in_chunk_offset = in_chunk_offset.saturating_add(sample_size as u64);
            sample_idx += 1;
        }
    }

    chapters.sort_by_key(|c| c.start_ms);
    Ok(chapters)
}

fn samples_per_chunk(stsc: &[StscEntry], chunk_one_based: u32) -> u32 {
    let mut spc = 1u32;
    for entry in stsc {
        if entry.first_chunk <= chunk_one_based {
            spc = entry.samples_per_chunk;
        } else {
            break;
        }
    }
    spc
}

fn read_u32_be(data: &[u8], offset: usize) -> Option<u32> {
    let b = data.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_u64_be(data: &[u8], offset: usize) -> Option<u64> {
    let b = data.get(offset..offset + 8)?;
    Some(u64::from_be_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

fn decode_utf16_be(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>().0.iter()
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_utf16_le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>().0.iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_text_bytes(bytes: &[u8]) -> String {
    let decoded = if bytes.starts_with(&[0xFE, 0xFF]) {
        decode_utf16_be(&bytes[2..])
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        decode_utf16_le(&bytes[2..])
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    decoded.trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string()
}

// ---------------------------------------------------------------------------
// Chapter-level fuzzy monotonic DP aligner (`Document` <-> `M4bMetadata`)
// ---------------------------------------------------------------------------

/// Matched pair between a document chapter and an M4B audio chapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChapterMatch {
    pub doc_chapter_index: usize,
    pub m4b_chapter_index: usize,
    pub doc_title: String,
    pub m4b_title: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub title_similarity: f64,
    pub duration_ratio_error: f64,
    pub confidence: f64,
}

/// Complete monotonic chapter alignment report between an e-book and an audiobook.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlignmentReport {
    pub matches: Vec<ChapterMatch>,
    pub unmatched_doc_chapters: Vec<usize>,
    pub unmatched_m4b_chapters: Vec<usize>,
    pub doc_chapter_count: usize,
    pub m4b_chapter_count: usize,
    pub matched_fraction_m4b: f64,
    pub matched_fraction_doc: f64,
    pub average_confidence: f64,
    pub average_title_similarity: f64,
    pub total_audio_duration_ms: u64,
    pub is_monotonic: bool,
}

/// Aligns M4B chapter markers to [`Document`] chapters using normalized title similarity,
/// in-text heading / opening-snippet matching, proportional duration compatibility,
/// monotonic Needleman-Wunsch DP, and a page-range proportional fallback for PDFs whose
/// chapters are predominantly generic `Pages X–Y` / `Page X` chunks.
pub fn align_chapters(doc: &Document, m4b: &M4bMetadata) -> AlignmentReport {
    let n = doc.chapters.len();
    let m = m4b.chapters.len();

    if n == 0 || m == 0 {
        return AlignmentReport {
            matches: Vec::new(),
            unmatched_doc_chapters: (0..n).collect(),
            unmatched_m4b_chapters: (0..m).collect(),
            doc_chapter_count: n,
            m4b_chapter_count: m,
            matched_fraction_m4b: 0.0,
            matched_fraction_doc: 0.0,
            average_confidence: 0.0,
            average_title_similarity: 0.0,
            total_audio_duration_ms: m4b.duration_ms,
            is_monotonic: true,
        };
    }

    // Precompute normalized titles, in-text heading/opening indexes, and proportional midpoints.
    let doc_norm: Vec<String> = doc
        .chapters
        .iter()
        .map(|c| normalize_title(&c.title))
        .collect();
    let m4b_norm: Vec<String> = m4b
        .chapters
        .iter()
        .map(|c| normalize_title(&c.title))
        .collect();
    let m4b_distinct: Vec<Vec<&str>> = m4b_norm
        .iter()
        .map(|s| distinctive_tokens(s))
        .collect();
    let doc_in_text: Vec<DocInText> = doc
        .chapters
        .iter()
        .map(DocInText::from_chapter)
        .collect();

    let doc_char_lens: Vec<f64> = doc
        .chapters
        .iter()
        .map(|c| c.text.chars().count().max(1) as f64)
        .collect();
    let total_doc_chars: f64 = doc_char_lens.iter().sum();
    let mut doc_cum = 0.0f64;
    let doc_fracs: Vec<(f64, f64)> = doc_char_lens
        .iter()
        .map(|&len| {
            let share = len / total_doc_chars;
            let mid = doc_cum + share * 0.5;
            doc_cum += share;
            (share, mid)
        })
        .collect();

    let total_audio = m4b.duration_ms.max(1) as f64;
    let m4b_fracs: Vec<(f64, f64)> = m4b
        .chapters
        .iter()
        .map(|c| {
            let share = (c.duration_ms() as f64) / total_audio;
            let mid = ((c.start_ms as f64) + (c.duration_ms() as f64) * 0.5) / total_audio;
            (share, mid)
        })
        .collect();

    // Primary pass: precompute effective title similarity (title match + in-text heading/opening boost).
    let cols_sim = m;
    let mut eff_sims = vec![0.0f64; n * cols_sim];
    for di in 0..n {
        for mj in 0..m {
            let raw_sim = title_similarity(&doc_norm[di], &m4b_norm[mj]);
            eff_sims[di * cols_sim + mj] = if raw_sim < 0.40 {
                let boosted = in_text_title_boost(&m4b_norm[mj], &m4b_distinct[mj], &doc_in_text[di]);
                raw_sim.max(boosted)
            } else {
                raw_sim
            };
        }
    }

    // Monotonic DP: states are (i in 0..=n, j in 0..=m).
    // 1 = match (i-1, j-1), 2 = skip doc chapter i-1, 3 = skip m4b chapter j-1.
    let cols = m + 1;
    let mut dp = vec![0.0f64; (n + 1) * cols];
    let mut back = vec![0u8; (n + 1) * cols];
    let skip_doc_penalty = -0.05f64;
    let skip_m4b_penalty = -0.05f64;

    for i in 1..=n {
        dp[i * cols] = dp[(i - 1) * cols] + skip_doc_penalty;
        back[i * cols] = 2;
    }
    for j in 1..=m {
        dp[j] = dp[j - 1] + skip_m4b_penalty;
        back[j] = 3;
    }

    for i in 1..=n {
        for j in 1..=m {
            let title_sim = eff_sims[(i - 1) * cols_sim + (j - 1)];
            let (d_share, d_mid) = doc_fracs[i - 1];
            let (a_share, a_mid) = m4b_fracs[j - 1];
            let dur_err = (d_share - a_share).abs();
            let pos_err = (d_mid - a_mid).abs();
            let dur_compat = (1.0 - (dur_err * 2.5).min(1.0)).max(0.0);
            let pos_compat = (1.0 - (pos_err * 2.0).min(1.0)).max(0.0);

            // Strongly favor title/heading matches, use duration & position as monotonic tie-breakers.
            let pair_score = if title_sim >= 0.40 {
                0.70 * title_sim + 0.18 * pos_compat + 0.12 * dur_compat
            } else if title_sim >= 0.25 && pos_compat >= 0.85 && dur_compat >= 0.80 {
                0.55 * title_sim + 0.25 * pos_compat + 0.20 * dur_compat - 0.30
            } else {
                // Reject unrelated front/back matter pairings in favor of skipping.
                -0.50
            };

            let match_score = dp[(i - 1) * cols + (j - 1)] + pair_score;
            let skip_doc = dp[(i - 1) * cols + j] + skip_doc_penalty;
            let skip_m4b = dp[i * cols + (j - 1)] + skip_m4b_penalty;

            let idx = i * cols + j;
            if match_score >= skip_doc && match_score >= skip_m4b {
                dp[idx] = match_score;
                back[idx] = 1;
            } else if skip_doc >= skip_m4b {
                dp[idx] = skip_doc;
                back[idx] = 2;
            } else {
                dp[idx] = skip_m4b;
                back[idx] = 3;
            }
        }
    }

    // Backtrack primary pass.
    let mut matches = Vec::new();
    let mut matched_doc = vec![false; n];
    let mut matched_m4b = vec![false; m];
    let (mut i, mut j) = (n, m);
    while i > 0 || j > 0 {
        let step = back[i * cols + j];
        match step {
            1 => {
                let di = i - 1;
                let mj = j - 1;
                let title_sim = eff_sims[di * cols_sim + mj];
                let (d_share, d_mid) = doc_fracs[di];
                let (a_share, a_mid) = m4b_fracs[mj];
                let dur_err = (d_share - a_share).abs();
                let pos_err = (d_mid - a_mid).abs();
                let dur_compat = (1.0 - (dur_err * 2.5).min(1.0)).max(0.0);
                let pos_compat = (1.0 - (pos_err * 2.0).min(1.0)).max(0.0);
                let confidence = (0.65 * title_sim + 0.20 * pos_compat + 0.15 * dur_compat)
                    .clamp(0.0, 1.0);

                // Filter out spurious low-title-similarity pairings (e.g. Copyright <-> Opening Credits).
                if title_sim >= 0.40 || (title_sim >= 0.25 && confidence >= 0.50) {
                    let mc = &m4b.chapters[mj];
                    matches.push(ChapterMatch {
                        doc_chapter_index: di,
                        m4b_chapter_index: mj,
                        doc_title: doc.chapters[di].title.clone(),
                        m4b_title: mc.title.clone(),
                        start_ms: mc.start_ms,
                        end_ms: mc.end_ms,
                        title_similarity: title_sim,
                        duration_ratio_error: dur_err,
                        confidence,
                    });
                    matched_doc[di] = true;
                    matched_m4b[mj] = true;
                }
                i -= 1;
                j -= 1;
            }
            2 => i -= 1,
            3 => j -= 1,
            _ => break,
        }
    }

    matches.reverse();

    // Fallback: when document chapters are predominantly generic page-range chunks
    // (e.g. `Pages 1–20`, `Pages 21-40`, `Page 5`) AND the primary title/in-text pass
    // matched < 25% of M4B chapters, run a monotonic proportional-position DP.
    let page_range_count = doc
        .chapters
        .iter()
        .filter(|c| is_page_range_title(&c.title))
        .count();
    let predominantly_page_range = page_range_count * 2 >= n;
    let primary_matched_frac = (matches.len() as f64) / (m as f64);

    if predominantly_page_range && primary_matched_frac < 0.25 {
        let (fb_matches, fb_doc, fb_m4b) = align_page_range_proportional(
            doc,
            m4b,
            &doc_fracs,
            &m4b_fracs,
            &eff_sims,
            cols_sim,
        );
        if fb_matches.len() > matches.len() {
            matches = fb_matches;
            matched_doc = fb_doc;
            matched_m4b = fb_m4b;
        }
    }

    let is_monotonic = matches.windows(2).all(|w| {
        w[0].doc_chapter_index < w[1].doc_chapter_index
            && w[0].m4b_chapter_index < w[1].m4b_chapter_index
            && w[0].start_ms <= w[1].start_ms
    });

    let unmatched_doc_chapters: Vec<usize> = matched_doc
        .iter()
        .enumerate()
        .filter_map(|(idx, &ok)| (!ok).then_some(idx))
        .collect();
    let unmatched_m4b_chapters: Vec<usize> = matched_m4b
        .iter()
        .enumerate()
        .filter_map(|(idx, &ok)| (!ok).then_some(idx))
        .collect();

    let average_confidence = if matches.is_empty() {
        0.0
    } else {
        matches.iter().map(|m| m.confidence).sum::<f64>() / (matches.len() as f64)
    };
    let average_title_similarity = if matches.is_empty() {
        0.0
    } else {
        matches.iter().map(|m| m.title_similarity).sum::<f64>() / (matches.len() as f64)
    };

    AlignmentReport {
        matched_fraction_m4b: (matches.len() as f64) / (m as f64),
        matched_fraction_doc: (matches.len() as f64) / (n as f64),
        matches,
        unmatched_doc_chapters,
        unmatched_m4b_chapters,
        doc_chapter_count: n,
        m4b_chapter_count: m,
        average_confidence,
        average_title_similarity,
        total_audio_duration_ms: m4b.duration_ms,
        is_monotonic,
    }
}

const IN_TEXT_HEADING_BOOST_SIM: f64 = 0.78;
const OPENING_SNIPPET_MAX_CHARS: usize = 800;
const PAGE_RANGE_MAX_CONFIDENCE: f64 = 0.65;
const PAGE_RANGE_MIN_POS_COMPAT: f64 = 0.65;

/// Pre-normalized heading blocks and opening snippet for fast in-text chapter title matching.
struct DocInText {
    headings_norm: Vec<String>,
    heading_tokens: Vec<HashSet<String>>,
    opening_norm: String,
    opening_tokens: HashSet<String>,
}

impl DocInText {
    fn from_chapter(chapter: &Chapter) -> Self {
        let mut headings_norm = Vec::new();
        let mut heading_tokens = Vec::new();
        for block in &chapter.blocks {
            if block.kind != BlockKind::Heading {
                continue;
            }
            let prefix_end = block
                .text
                .char_indices()
                .nth(240)
                .map(|(i, _)| i)
                .unwrap_or(block.text.len());
            let norm = normalize_title(&block.text[..prefix_end]);
            if norm.is_empty() {
                continue;
            }
            let toks: HashSet<String> = distinctive_tokens(&norm)
                .into_iter()
                .map(str::to_string)
                .collect();
            headings_norm.push(norm);
            heading_tokens.push(toks);
        }

        // Take up to ~1200 raw chars so punctuation/linebreaks don't cut off the first ~800 normalized chars.
        let raw_end = chapter
            .text
            .char_indices()
            .nth(1200)
            .map(|(i, _)| i)
            .unwrap_or(chapter.text.len());
        let mut opening_norm = normalize_title(&chapter.text[..raw_end]);
        if opening_norm.chars().count() > OPENING_SNIPPET_MAX_CHARS {
            let cut = opening_norm
                .char_indices()
                .nth(OPENING_SNIPPET_MAX_CHARS)
                .map(|(i, _)| i)
                .unwrap_or(opening_norm.len());
            let word_cut = opening_norm[..cut].rfind(' ').unwrap_or(cut);
            opening_norm.truncate(word_cut);
        }
        let opening_tokens: HashSet<String> = distinctive_tokens(&opening_norm)
            .into_iter()
            .map(str::to_string)
            .collect();

        Self {
            headings_norm,
            heading_tokens,
            opening_norm,
            opening_tokens,
        }
    }
}

fn is_generic_m4b_label(m4b_norm: &str) -> bool {
    matches!(
        m4b_norm,
        "" | "opening credits"
            | "end credits"
            | "closing credits"
            | "credits"
            | "title"
            | "title page"
            | "cover"
            | "copyright"
            | "intro"
            | "introduction"
            | "front matter"
            | "back matter"
            | "bonus"
            | "publisher"
            | "colophon"
            | "table of contents"
            | "contents"
    )
}

fn is_title_stopword(tok: &str) -> bool {
    matches!(
        tok,
        "a" | "an"
            | "the"
            | "and"
            | "or"
            | "but"
            | "of"
            | "in"
            | "on"
            | "at"
            | "to"
            | "for"
            | "with"
            | "by"
            | "from"
            | "as"
            | "is"
            | "was"
            | "are"
            | "were"
            | "be"
            | "been"
            | "being"
            | "it"
            | "its"
            | "this"
            | "that"
            | "these"
            | "those"
            | "not"
            | "no"
            | "into"
            | "onto"
            | "over"
            | "under"
            | "chapter"
            | "ch"
            | "part"
            | "book"
            | "act"
            | "section"
            | "sec"
            | "volume"
            | "vol"
            | "page"
            | "pages"
    )
}

fn distinctive_tokens(norm: &str) -> Vec<&str> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for tok in norm.split_whitespace() {
        if is_title_stopword(tok) {
            continue;
        }
        let has_alpha = tok.chars().any(|c| c.is_alphabetic());
        let len = tok.chars().count();
        if ((has_alpha && len >= 2) || (!has_alpha && len >= 3))
            && seen.insert(tok) {
                out.push(tok);
            }
    }
    out
}

fn contains_whole_phrase(haystack: &str, needle: &str) -> bool {
    if haystack.is_empty() || needle.is_empty() {
        return false;
    }
    if haystack == needle {
        return true;
    }
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(needle) {
        let pos = start + rel;
        let end = pos + needle.len();
        let left_ok = pos == 0 || haystack.as_bytes()[pos - 1] == b' ';
        let right_ok = end == haystack.len() || haystack.as_bytes()[end] == b' ';
        if left_ok && right_ok {
            return true;
        }
        let step = haystack[pos..].chars().next().map_or(1, char::len_utf8);
        start = pos + step;
    }
    false
}

/// Checks whether a normalized M4B chapter title appears directly or with >= 0.75
/// distinctive non-stopword token overlap inside a chapter's `BlockKind::Heading`
/// blocks or its opening ~800 normalized characters.
fn in_text_title_boost(m4b_norm: &str, m4b_distinct: &[&str], doc_in_text: &DocInText) -> f64 {
    if is_generic_m4b_label(m4b_norm) {
        return 0.0;
    }
    let non_ws_chars = m4b_norm.chars().filter(|c| !c.is_whitespace()).count();
    if non_ws_chars < 4 {
        return 0.0;
    }

    // 1. Check explicit heading blocks first.
    for (h_norm, h_toks) in doc_in_text
        .headings_norm
        .iter()
        .zip(doc_in_text.heading_tokens.iter())
    {
        if contains_whole_phrase(h_norm, m4b_norm) {
            return IN_TEXT_HEADING_BOOST_SIM;
        }
        if !m4b_distinct.is_empty() {
            let hits = m4b_distinct
                .iter()
                .filter(|t| h_toks.contains(**t))
                .count();
            let overlap = (hits as f64) / (m4b_distinct.len() as f64);
            let enough_tokens = if m4b_distinct.len() == 1 {
                hits == 1 && m4b_distinct[0].chars().count() >= 5
            } else {
                hits >= 2
            };
            if enough_tokens && overlap >= 0.75 {
                return IN_TEXT_HEADING_BOOST_SIM;
            }
        }
    }

    // 2. Check the opening ~800 normalized characters of chapter text.
    if !doc_in_text.opening_norm.is_empty() {
        let is_multi_token = m4b_norm.contains(' ');
        if (is_multi_token || (m4b_distinct.len() == 1 && non_ws_chars >= 6))
            && contains_whole_phrase(&doc_in_text.opening_norm, m4b_norm)
        {
            return IN_TEXT_HEADING_BOOST_SIM;
        }
        if m4b_distinct.len() >= 2 {
            let hits = m4b_distinct
                .iter()
                .filter(|t| doc_in_text.opening_tokens.contains(**t))
                .count();
            let overlap = (hits as f64) / (m4b_distinct.len() as f64);
            if hits >= 2 && overlap >= 0.75 {
                return IN_TEXT_HEADING_BOOST_SIM;
            }
        }
    }

    0.0
}

/// Returns true when a chapter title is a generic PDF page-range label such as
/// `"Pages 1–20"`, `"Pages 21-40"`, `"Pages 1 to 20"`, `"Page 5"`, `"p. 5"`, or `"pp. 1–10"`.
fn is_page_range_title(title: &str) -> bool {
    let trimmed = title.trim().to_ascii_lowercase();
    let rest = if let Some(r) = trimmed.strip_prefix("pages") {
        r
    } else if let Some(r) = trimmed.strip_prefix("page") {
        r
    } else if let Some(r) = trimmed.strip_prefix("pp.") {
        r
    } else if let Some(r) = trimmed.strip_prefix("p.") {
        r
    } else {
        return false;
    };
    let rest = rest.trim();
    if !rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return false;
    }
    let after_first = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    if after_first.is_empty() {
        return true;
    }
    let after_first = after_first.trim_start();
    let after_sep = if let Some(s) = after_first.strip_prefix(['-', '\u{2013}', '\u{2014}']) {
        s
    } else if let Some(s) = after_first.strip_prefix("to") {
        if s.starts_with(|c: char| c.is_whitespace() || c.is_ascii_digit()) {
            s
        } else {
            return false;
        }
    } else {
        return false;
    };
    let second = after_sep.trim();
    !second.is_empty() && second.chars().all(|c| c.is_ascii_digit())
}

/// Monotonic proportional-position DP fallback for generic page-range PDF chapters.
fn align_page_range_proportional(
    doc: &Document,
    m4b: &M4bMetadata,
    doc_fracs: &[(f64, f64)],
    m4b_fracs: &[(f64, f64)],
    eff_sims: &[f64],
    cols_sim: usize,
) -> (Vec<ChapterMatch>, Vec<bool>, Vec<bool>) {
    let n = doc.chapters.len();
    let m = m4b.chapters.len();
    let cols = m + 1;
    let mut dp = vec![0.0f64; (n + 1) * cols];
    let mut back = vec![0u8; (n + 1) * cols];
    let skip_doc_penalty = -0.05f64;
    let skip_m4b_penalty = -0.05f64;

    for i in 1..=n {
        dp[i * cols] = dp[(i - 1) * cols] + skip_doc_penalty;
        back[i * cols] = 2;
    }
    for j in 1..=m {
        dp[j] = dp[j - 1] + skip_m4b_penalty;
        back[j] = 3;
    }

    for i in 1..=n {
        for j in 1..=m {
            let (d_share, d_mid) = doc_fracs[i - 1];
            let (a_share, a_mid) = m4b_fracs[j - 1];
            let dur_err = (d_share - a_share).abs();
            let pos_err = (d_mid - a_mid).abs();
            let dur_compat = (1.0 - (dur_err * 2.5).min(1.0)).max(0.0);
            let pos_compat = (1.0 - (pos_err * 2.0).min(1.0)).max(0.0);

            let pair_score = if pos_compat >= PAGE_RANGE_MIN_POS_COMPAT {
                0.55 * pos_compat + 0.45 * dur_compat
            } else {
                -0.50
            };

            let match_score = dp[(i - 1) * cols + (j - 1)] + pair_score;
            let skip_doc = dp[(i - 1) * cols + j] + skip_doc_penalty;
            let skip_m4b = dp[i * cols + (j - 1)] + skip_m4b_penalty;

            let idx = i * cols + j;
            if match_score >= skip_doc && match_score >= skip_m4b {
                dp[idx] = match_score;
                back[idx] = 1;
            } else if skip_doc >= skip_m4b {
                dp[idx] = skip_doc;
                back[idx] = 2;
            } else {
                dp[idx] = skip_m4b;
                back[idx] = 3;
            }
        }
    }

    let mut matches = Vec::new();
    let mut matched_doc = vec![false; n];
    let mut matched_m4b = vec![false; m];
    let (mut i, mut j) = (n, m);
    while i > 0 || j > 0 {
        let step = back[i * cols + j];
        match step {
            1 => {
                let di = i - 1;
                let mj = j - 1;
                let (d_share, d_mid) = doc_fracs[di];
                let (a_share, a_mid) = m4b_fracs[mj];
                let dur_err = (d_share - a_share).abs();
                let pos_err = (d_mid - a_mid).abs();
                let dur_compat = (1.0 - (dur_err * 2.5).min(1.0)).max(0.0);
                let pos_compat = (1.0 - (pos_err * 2.0).min(1.0)).max(0.0);

                if pos_compat >= PAGE_RANGE_MIN_POS_COMPAT {
                    let mc = &m4b.chapters[mj];
                    let confidence = (0.55 * pos_compat + 0.45 * dur_compat)
                        .clamp(0.0, PAGE_RANGE_MAX_CONFIDENCE);
                    matches.push(ChapterMatch {
                        doc_chapter_index: di,
                        m4b_chapter_index: mj,
                        doc_title: doc.chapters[di].title.clone(),
                        m4b_title: mc.title.clone(),
                        start_ms: mc.start_ms,
                        end_ms: mc.end_ms,
                        title_similarity: eff_sims[di * cols_sim + mj],
                        duration_ratio_error: dur_err,
                        confidence,
                    });
                    matched_doc[di] = true;
                    matched_m4b[mj] = true;
                }
                i -= 1;
                j -= 1;
            }
            2 => i -= 1,
            3 => j -= 1,
            _ => break,
        }
    }

    matches.reverse();
    (matches, matched_doc, matched_m4b)
}

/// Normalizes a chapter title for fuzzy matching (lowercased, punctuation stripped,
/// Roman numerals after structural prefixes normalized to decimal digits).
pub fn normalize_title(title: &str) -> String {
    let mut raw_tokens = Vec::new();
    let mut buf = String::new();
    for ch in title.chars() {
        if ch.is_alphanumeric() {
            for low in ch.to_lowercase() {
                buf.push(low);
            }
        } else if !buf.is_empty() {
            raw_tokens.push(std::mem::take(&mut buf));
        }
    }
    if !buf.is_empty() {
        raw_tokens.push(buf);
    }

    let mut out = Vec::with_capacity(raw_tokens.len());
    for (idx, tok) in raw_tokens.iter().enumerate() {
        let prev = if idx > 0 {
            raw_tokens[idx - 1].as_str()
        } else {
            ""
        };
        let is_struct_prefix = matches!(
            prev,
            "chapter" | "ch" | "part" | "book" | "act" | "volume" | "vol" | "section" | "sec"
        );
        if (is_struct_prefix || (tok.len() >= 2 && idx + 1 == raw_tokens.len()))
            && let Some(num) = parse_roman(tok)
        {
            out.push(num.to_string());
            continue;
        }
        // Strip leading zeros on pure digit tokens ("01" -> "1").
        if tok.chars().all(|c| c.is_ascii_digit()) {
            let trimmed = tok.trim_start_matches('0');
            out.push(if trimmed.is_empty() {
                "0".to_string()
            } else {
                trimmed.to_string()
            });
            continue;
        }
        out.push(tok.clone());
    }
    out.join(" ")
}

fn parse_roman(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 10 {
        return None;
    }
    let val = |c: char| -> Option<u32> {
        match c {
            'i' => Some(1),
            'v' => Some(5),
            'x' => Some(10),
            'l' => Some(50),
            'c' => Some(100),
            'd' => Some(500),
            'm' => Some(1000),
            _ => None,
        }
    };
    let chars: Vec<i32> = s.chars().map(|c| val(c).map(|v| v as i32)).collect::<Option<_>>()?;
    let mut total = 0i32;
    for i in 0..chars.len() {
        let cur = chars[i];
        let next = chars.get(i + 1).copied().unwrap_or(0);
        if cur < next {
            // Avoid nonsense like "vx"
            if next > cur * 10 {
                return None;
            }
            total -= cur;
        } else {
            total += cur;
        }
    }
    // Re-check canonical Roman encoding so random words like "mix" or "did" aren't converted.
    if total <= 0 || total > 399 {
        return None;
    }
    let total = total as u32;
    if to_roman_lower(total) != s {
        return None;
    }
    Some(total)
}

fn to_roman_lower(mut n: u32) -> String {
    const TABLE: &[(u32, &str)] = &[
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut s = String::new();
    for &(v, sym) in TABLE {
        while n >= v {
            s.push_str(sym);
            n -= v;
        }
    }
    s
}

/// Computes normalized similarity (`0.0..=1.0`) between two normalized chapter titles.
pub fn title_similarity(a: &str, b: &str) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let lev = normalized_levenshtein(a, b);
    let ta: HashSet<&str> = a.split_whitespace().collect();
    let tb: HashSet<&str> = b.split_whitespace().collect();
    let inter = ta.intersection(&tb).count() as f64;
    let union = ta.union(&tb).count().max(1) as f64;
    let jaccard = inter / union;
    let min_len = ta.len().min(tb.len()).max(1) as f64;
    let containment = inter / min_len;

    // Penalize conflicting explicit numbers (e.g., "chapter 2" vs "chapter 3").
    let nums_a: Vec<&str> = a
        .split_whitespace()
        .filter(|t| t.chars().all(|c| c.is_ascii_digit()))
        .collect();
    let nums_b: Vec<&str> = b
        .split_whitespace()
        .filter(|t| t.chars().all(|c| c.is_ascii_digit()))
        .collect();
    let num_factor = if !nums_a.is_empty() && !nums_b.is_empty() {
        if nums_a == nums_b {
            1.0
        } else {
            0.30
        }
    } else {
        1.0
    };

    let base = (0.45 * lev + 0.35 * jaccard + 0.20 * containment).clamp(0.0, 1.0);
    // Strong boost when one normalized title cleanly contains the other and numbers agree.
    let boosted = if (a.contains(b) || b.contains(a)) && num_factor > 0.5 && min_len >= 1.0 {
        base.max(0.82 * (min_len / ta.len().max(tb.len()) as f64).max(0.75))
    } else {
        base
    };
    (boosted * num_factor).clamp(0.0, 1.0)
}

fn normalized_levenshtein(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let ca: Vec<char> = a.chars().collect();
    let cb: Vec<char> = b.chars().collect();
    let max_len = ca.len().max(cb.len());
    if max_len == 0 {
        return 1.0;
    }
    let dist = levenshtein_distance(&ca, &cb);
    1.0 - (dist as f64) / (max_len as f64)
}

fn levenshtein_distance(a: &[char], b: &[char]) -> usize {
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

// ---------------------------------------------------------------------------
// Word-level fuzzy monotonic DP transcript aligner & drift detection
// ---------------------------------------------------------------------------

/// Single ASR/Whisper timed word token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimedWord {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

impl TimedWord {
    pub fn new(text: impl Into<String>, start_ms: u64, end_ms: u64) -> Self {
        Self {
            text: text.into(),
            start_ms,
            end_ms: end_ms.max(start_ms),
        }
    }
}

/// Aligned block-level span mapping audio timestamps to exact `Chapter::text` offsets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlignedSpan {
    pub block_id: String,
    pub chapter_title: String,
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub utf8_start: usize,
    pub utf8_end: usize,
    pub utf16_start: usize,
    pub utf16_end: usize,
    /// Confidence in `0.0..=1.0`.
    pub confidence: f64,
    pub matched_words: usize,
    pub expected_words: usize,
    pub inserted_words: usize,
    pub deleted_words: usize,
    pub drift_detected: bool,
    /// Signed drift offset (`actual_start_ms - expected_start_ms`).
    pub drift_ms: i64,
}

/// Tunable thresholds for timing drift detection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DriftConfig {
    /// Minimum unexplained silence/jump gap between consecutive spans (ms).
    pub max_gap_ms: u64,
    /// Absolute offset drift threshold vs expected speaking pace (ms).
    pub drift_threshold_ms: i64,
    /// Relative drift threshold as a fraction of span duration.
    pub relative_drift_threshold: f64,
    /// Confidence floor below which timing anomalies are flagged.
    pub low_confidence_floor: f64,
}

impl Default for DriftConfig {
    fn default() -> Self {
        Self {
            max_gap_ms: 2_500,
            drift_threshold_ms: 2_000,
            relative_drift_threshold: 0.35,
            low_confidence_floor: 0.55,
        }
    }
}

/// Structured timing drift event reported by [`detect_drift`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DriftEvent {
    pub span_index: usize,
    pub block_id: String,
    pub drift_ms: i64,
    pub confidence: f64,
    pub reason: String,
}

/// Inspects an ordered sequence of [`AlignedSpan`] entries and reports drift anomalies.
pub fn detect_drift(spans: &[AlignedSpan], config: &DriftConfig) -> Vec<DriftEvent> {
    let mut events = Vec::new();
    for (idx, span) in spans.iter().enumerate() {
        if let Some(prev) = idx.checked_sub(1).and_then(|i| spans.get(i)) {
            let gap = span.start_ms.saturating_sub(prev.end_ms);
            if gap > config.max_gap_ms {
                events.push(DriftEvent {
                    span_index: idx,
                    block_id: span.block_id.clone(),
                    drift_ms: gap as i64,
                    confidence: span.confidence,
                    reason: format!("unaligned gap of {gap} ms exceeds {} ms", config.max_gap_ms),
                });
                continue;
            }
        }
        let span_dur = span.end_ms.saturating_sub(span.start_ms) as f64;
        let dyn_thresh = (config.drift_threshold_ms as f64)
            .max(span_dur * config.relative_drift_threshold) as i64;
        if span.drift_ms.abs() > dyn_thresh {
            events.push(DriftEvent {
                span_index: idx,
                block_id: span.block_id.clone(),
                drift_ms: span.drift_ms,
                confidence: span.confidence,
                reason: format!(
                    "timing drift {} ms exceeds ±{dyn_thresh} ms threshold",
                    span.drift_ms
                ),
            });
        } else if span.confidence < config.low_confidence_floor && span.drift_detected {
            events.push(DriftEvent {
                span_index: idx,
                block_id: span.block_id.clone(),
                drift_ms: span.drift_ms,
                confidence: span.confidence,
                reason: format!(
                    "low alignment confidence ({:.2}) with drift {} ms",
                    span.confidence, span.drift_ms
                ),
            });
        }
    }
    events
}

#[derive(Debug, Clone)]
struct DocWord {
    norm: String,
    block_idx: usize,
    utf8_start: usize,
    utf8_end: usize,
}

#[derive(Debug, Clone)]
struct BlockMeta {
    id: String,
    utf8_start: usize,
    utf8_end: usize,
    utf16_start: usize,
    utf16_end: usize,
    text: String,
    word_indices: Vec<usize>,
}

/// Aligns Whisper/ASR timed words monotonically against a [`Chapter`]'s canonical blocks
/// using fuzzy DP (exact for normal chapters, adaptive banded for very long chapters),
/// returning exact UTF-8/UTF-16 offsets, per-span confidence, and drift metadata.
pub fn align_transcript_to_chapter(chapter: &Chapter, timed_words: &[TimedWord]) -> Vec<AlignedSpan> {
    align_transcript_to_chapter_with_config(chapter, timed_words, &DriftConfig::default())
}

/// Same as [`align_transcript_to_chapter`] with explicit [`DriftConfig`] thresholds.
pub fn align_transcript_to_chapter_with_config(
    chapter: &Chapter,
    timed_words: &[TimedWord],
    drift_config: &DriftConfig,
) -> Vec<AlignedSpan> {
    let (blocks, doc_words) = tokenize_chapter_blocks(chapter);
    if blocks.is_empty() || doc_words.is_empty() || timed_words.is_empty() {
        return Vec::new();
    }

    let hyp_norms: Vec<String> = timed_words
        .iter()
        .map(|w| normalize_word(&w.text))
        .collect();

    let n = doc_words.len();
    let m = hyp_norms.len();

    let pairs = if n.saturating_mul(m) <= FULL_DP_CELL_LIMIT {
        dp_align_exact(&doc_words, &hyp_norms)
    } else {
        dp_align_banded(&doc_words, &hyp_norms)
    };

    // Per-block accumulators.
    let mut matched_count = vec![0usize; blocks.len()];
    let mut sim_sum = vec![0.0f64; blocks.len()];
    let mut inserted_count = vec![0usize; blocks.len()];
    let mut block_min_start: Vec<Option<u64>> = vec![None; blocks.len()];
    let mut block_max_end: Vec<Option<u64>> = vec![None; blocks.len()];
    let mut block_utf8_min: Vec<Option<usize>> = vec![None; blocks.len()];
    let mut block_utf8_max: Vec<Option<usize>> = vec![None; blocks.len()];
    let mut last_matched_block: Option<usize> = None;

    let mut total_matched = 0usize;
    let mut total_matched_dur_ms = 0u64;

    for op in &pairs {
        match *op {
            AlignOp::Match { doc_i, hyp_j, sim } => {
                let dw = &doc_words[doc_i];
                let tw = &timed_words[hyp_j];
                let b = dw.block_idx;
                matched_count[b] += 1;
                sim_sum[b] += sim;
                block_min_start[b] = Some(block_min_start[b].map_or(tw.start_ms, |v| v.min(tw.start_ms)));
                block_max_end[b] = Some(block_max_end[b].map_or(tw.end_ms, |v| v.max(tw.end_ms)));
                block_utf8_min[b] = Some(block_utf8_min[b].map_or(dw.utf8_start, |v| v.min(dw.utf8_start)));
                block_utf8_max[b] = Some(block_utf8_max[b].map_or(dw.utf8_end, |v| v.max(dw.utf8_end)));
                last_matched_block = Some(b);
                total_matched += 1;
                total_matched_dur_ms = total_matched_dur_ms.saturating_add(tw.end_ms.saturating_sub(tw.start_ms));
            }
            AlignOp::Insert { .. } => {
                if let Some(b) = last_matched_block {
                    inserted_count[b] += 1;
                }
            }
            AlignOp::Delete { .. } => {}
        }
    }

    // Estimate average speaking duration per word (ms/word) from matched tokens.
    let global_start_ms = timed_words.first().map(|w| w.start_ms).unwrap_or(0);
    let global_end_ms = timed_words
        .last()
        .map(|w| w.end_ms.max(w.start_ms.saturating_add(1)))
        .unwrap_or(global_start_ms.saturating_add(1));
    let total_span_ms = global_end_ms.saturating_sub(global_start_ms).max(1);
    let ms_per_word = if total_matched >= 2 && total_matched_dur_ms > 0 {
        (total_matched_dur_ms as f64 / total_matched as f64).clamp(150.0, 900.0)
    } else {
        (total_span_ms as f64 / n.max(1) as f64).clamp(150.0, 900.0)
    };

    // Build contiguous, monotonic block-level spans with interpolation for unmatched blocks.
    let mut raw_spans: Vec<AlignedSpan> = Vec::with_capacity(blocks.len());
    let mut matched_anchors: Vec<(usize, u64, u64)> = Vec::new();
    for b in 0..blocks.len() {
        if let (Some(s), Some(e)) = (block_min_start[b], block_max_end[b]) {
            matched_anchors.push((b, s, e.max(s.saturating_add(1))));
        }
    }

    // Fallback if zero words matched at all: distribute proportionally.
    let mut cursor_ms = global_start_ms;
    let mut prev_anchor_end: Option<u64> = None;
    let mut expected_cursor_ms = global_start_ms as f64;
    let mut anchor_pos = 0usize;

    for (b_idx, block) in blocks.iter().enumerate() {
        let expected_words = block.word_indices.len().max(1);
        let matched = matched_count[b_idx];
        let inserted = inserted_count[b_idx];
        let deleted = expected_words.saturating_sub(matched);

        let (start_ms, end_ms) = if let (Some(s), Some(e)) =
            (block_min_start[b_idx], block_max_end[b_idx])
        {
            while anchor_pos < matched_anchors.len() && matched_anchors[anchor_pos].0 <= b_idx {
                anchor_pos += 1;
            }
            let clamped_s = s.max(cursor_ms);
            let clamped_e = e.max(clamped_s.saturating_add(1));
            (clamped_s, clamped_e)
        } else {
            // Interpolate smoothly between previous end and next matched anchor start.
            let next_start = matched_anchors
                .get(anchor_pos)
                .map(|&(_, ns, _)| ns)
                .unwrap_or(global_end_ms);
            let remaining_blocks = matched_anchors
                .get(anchor_pos)
                .map(|&(nb, _, _)| nb.saturating_sub(b_idx))
                .unwrap_or(blocks.len().saturating_sub(b_idx))
                .max(1) as u64;
            let avail = next_start.saturating_sub(cursor_ms);
            let est = ((expected_words as f64 * ms_per_word).round() as u64).max(100);
            let dur = if avail > remaining_blocks {
                (avail / remaining_blocks).min(est.max(avail / remaining_blocks))
            } else {
                100
            };
            let s = cursor_ms;
            let e = s.saturating_add(dur.max(1));
            (s, e)
        };

        // Calculate confidence score (0.0..=1.0).
        let recall = (matched as f64) / (expected_words as f64);
        let avg_sim = if matched > 0 {
            sim_sum[b_idx] / (matched as f64)
        } else {
            0.0
        };
        let ins_ratio = (inserted as f64) / (expected_words as f64 + inserted as f64);
        let confidence = (0.50 * recall + 0.40 * avg_sim + 0.10 * (1.0 - ins_ratio)).clamp(0.0, 1.0);

        // Compute drift against expected pace cursor AND unexplained inter-span gap.
        let gap_ms = prev_anchor_end
            .map(|pe| start_ms.saturating_sub(pe))
            .unwrap_or(0);
        let expected_i128 = expected_cursor_ms.round() as i128;
        let pace_drift_i128 = i128::from(start_ms).saturating_sub(expected_i128);
        let pace_drift_abs = pace_drift_i128.unsigned_abs();
        let span_dur = end_ms.saturating_sub(start_ms) as f64;
        let dyn_thresh = (drift_config.drift_threshold_ms as f64)
            .max(span_dur * drift_config.relative_drift_threshold)
            .max(0.0) as u128;

        let gap_drift = gap_ms > drift_config.max_gap_ms;
        let pace_drift = pace_drift_abs > dyn_thresh;
        let low_conf_skew = confidence < drift_config.low_confidence_floor
            && (gap_ms > 1_000 || pace_drift_abs > 1_000);
        let drift_detected = gap_drift || pace_drift || low_conf_skew;
        let drift_ms = if gap_drift && u128::from(gap_ms) > pace_drift_abs {
            gap_ms.min(i64::MAX as u64) as i64
        } else {
            pace_drift_i128.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
        };

        // Exact UTF-8/UTF-16 offsets in `chapter.text`.
        let (utf8_start, utf8_end, utf16_start, utf16_end) = (
            block.utf8_start,
            block.utf8_end,
            block.utf16_start,
            block.utf16_end,
        );

        let _ = (block_utf8_min[b_idx], block_utf8_max[b_idx]);

        raw_spans.push(AlignedSpan {
            block_id: block.id.clone(),
            chapter_title: chapter.title.clone(),
            text: block.text.clone(),
            start_ms,
            end_ms,
            utf8_start,
            utf8_end,
            utf16_start,
            utf16_end,
            confidence,
            matched_words: matched,
            expected_words,
            inserted_words: inserted,
            deleted_words: deleted,
            drift_detected,
            drift_ms,
        });

        cursor_ms = end_ms;
        prev_anchor_end = Some(end_ms);
        // Track expected pace cursor softly toward actual matched rate so a single
        // early jump is detected without false-flagging every normal block after it
        // ONLY when the jump stabilizes; actually keep raw cumulative pace until drift
        // is huge so downstream blocks report their cumulative offset cleanly.
        expected_cursor_ms += expected_words as f64 * ms_per_word;
    }

    raw_spans
}

/// Converts aligned spans from one or more chapters into a valid, checksum-sealed
/// [`ReadAlongBundle`] ready for [`crate::timeline::Timeline::from_bundle`] and
/// [`crate::repair::repair_from_bundle`].
///
/// Closes leading silence (starting at `0 ms`) and inter-span gaps cleanly so all
/// timeline invariants (`start == 0`, contiguous, `ms > 0`, unique anchor keys) hold.
pub fn build_readalong_bundle(
    edition: Edition,
    recording_sha256: impl Into<String>,
    spans: &[AlignedSpan],
) -> Result<ReadAlongBundle> {
    if spans.is_empty() {
        return Err(ReaderError::InvalidTimeline(
            "cannot build ReadAlongBundle from empty aligned spans".into(),
        ));
    }
    let mut intervals = Vec::with_capacity(spans.len());
    let mut seen_keys: HashMap<String, usize> = HashMap::new();
    let mut cursor_ms = 0u64;

    for (idx, span) in spans.iter().enumerate() {
        let base_key = if span.block_id.is_empty() {
            format!("span-{idx}")
        } else {
            span.block_id.clone()
        };
        let count = seen_keys.entry(base_key.clone()).or_insert(0);
        let key = if *count == 0 {
            base_key
        } else {
            format!("{base_key}#{count}")
        };
        *count += 1;

        let target_end = span.end_ms.max(cursor_ms.saturating_add(1));
        let duration_ms = target_end.saturating_sub(cursor_ms).max(1);
        cursor_ms = cursor_ms.saturating_add(duration_ms);

        intervals.push(ReadAlongInterval {
            ms: duration_ms,
            passage: ReadAlongPassage {
                keys: vec![key],
                chapter: span.chapter_title.clone(),
                text: span.text.clone(),
                kind: ReadAlongPassageKind::Source,
                source_start: Some(span.utf8_start),
                source_end: Some(span.utf8_end),
                source_utf16_start: Some(span.utf16_start),
                source_utf16_end: Some(span.utf16_end),
            },
        });
    }

    Ok(ReadAlongBundle::build(
        edition.as_str(),
        recording_sha256.into(),
        intervals,
    )?)
}

fn tokenize_chapter_blocks(chapter: &Chapter) -> (Vec<BlockMeta>, Vec<DocWord>) {
    let mut blocks = Vec::new();
    let mut words = Vec::new();
    let text = &chapter.text;

    for (b_idx, block) in chapter.blocks.iter().enumerate() {
        if block.kind == BlockKind::SceneBreak {
            continue;
        }
        let s = block.source_start.min(text.len());
        let e = block.source_end.min(text.len());
        if s >= e || !text.is_char_boundary(s) || !text.is_char_boundary(e) {
            continue;
        }
        let slice = &text[s..e];
        let u16s = utf8_to_utf16_offset(text, s);
        let u16e = u16s + slice.encode_utf16().count();
        let meta_idx = blocks.len();
        let mut word_indices = Vec::new();

        // Split slice into word tokens preserving exact UTF-8 byte offsets in `chapter.text`.
        let mut tok_start: Option<usize> = None;
        for (rel, ch) in slice.char_indices() {
            if ch.is_alphanumeric() || ch == '\'' || ch == '\u{2019}' {
                if tok_start.is_none() {
                    tok_start = Some(rel);
                }
            } else if let Some(ts) = tok_start.take() {
                let norm = normalize_word(&slice[ts..rel]);
                if !norm.is_empty() {
                    word_indices.push(words.len());
                    words.push(DocWord {
                        norm,
                        block_idx: meta_idx,
                        utf8_start: s + ts,
                        utf8_end: s + rel,
                    });
                }
            }
        }
        if let Some(ts) = tok_start {
            let norm = normalize_word(&slice[ts..]);
            if !norm.is_empty() {
                word_indices.push(words.len());
                words.push(DocWord {
                    norm,
                    block_idx: meta_idx,
                    utf8_start: s + ts,
                    utf8_end: e,
                });
            }
        }

        if word_indices.is_empty() {
            continue;
        }

        let id = if block.id.is_empty() {
            format!("blk-{b_idx}")
        } else {
            block.id.clone()
        };

        blocks.push(BlockMeta {
            id,
            utf8_start: s,
            utf8_end: e,
            utf16_start: u16s,
            utf16_end: u16e,
            text: slice.to_string(),
            word_indices,
        });
    }

    (blocks, words)
}

fn normalize_word(w: &str) -> String {
    let mut out = String::with_capacity(w.len());
    for ch in w.chars() {
        if ch.is_alphanumeric() {
            for low in ch.to_lowercase() {
                out.push(low);
            }
        }
    }
    out
}

fn word_match_score(doc_w: &str, hyp_w: &str) -> (f32, f64) {
    if doc_w == hyp_w {
        return (2.0, 1.0);
    }
    if doc_w.is_empty() || hyp_w.is_empty() {
        return (-1.5, 0.0);
    }
    // Fast length-bound rejection avoids running Levenshtein on unrelated off-diagonal pairs.
    let (len_a, len_b) = (doc_w.len(), hyp_w.len());
    let max_b = len_a.max(len_b);
    let min_b = len_a.min(len_b);
    if min_b * 2 < max_b {
        return (-1.5, 0.0);
    }
    // Fast-path for short ASCII words (zero heap allocations).
    if doc_w.is_ascii() && hyp_w.is_ascii() && len_a <= 64 && len_b <= 64 {
        let ab = doc_w.as_bytes();
        let bb = hyp_w.as_bytes();
        // Quick first-byte / last-byte check: if neither matches and word is short, reject cheaply.
        if min_b <= 3 && ab[0] != bb[0] && ab[len_a - 1] != bb[len_b - 1] {
            return (-1.5, 0.0);
        }
        let max_len = max_b;
        let dist = ascii_levenshtein_stack(ab, bb);
        let sim = 1.0 - (dist as f64) / (max_len as f64);
        return if sim >= 0.72 {
            ((sim as f32) * 1.8, sim)
        } else if sim >= 0.50 && min_b >= 4 {
            ((sim as f32) * 0.8 - 0.5, sim)
        } else {
            (-1.5, sim)
        };
    }
    let sim = normalized_levenshtein(doc_w, hyp_w);
    if sim >= 0.72 {
        ((sim as f32) * 1.8, sim)
    } else if sim >= 0.50 && min_b >= 4 {
        ((sim as f32) * 0.8 - 0.5, sim)
    } else {
        (-1.5, sim)
    }
}

#[inline]
fn ascii_levenshtein_stack(a: &[u8], b: &[u8]) -> usize {
    let m = b.len();
    let mut prev = [0usize; 65];
    let mut curr = [0usize; 65];
    for (j, slot) in prev.iter_mut().enumerate().take(m + 1) {
        *slot = j;
    }
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        prev[..=m].copy_from_slice(&curr[..=m]);
    }
    prev[m]
}

#[derive(Debug, Clone, Copy)]
enum AlignOp {
    Match { doc_i: usize, hyp_j: usize, sim: f64 },
    Insert { _hyp_j: usize },
    Delete { _doc_i: usize },
}

/// Exact monotonic Levenshtein/Smith-Waterman DP alignment for normal-sized chapters.
/// Allows free leading/trailing transcript words so intros/outros never corrupt interior matches.
fn dp_align_exact(doc_words: &[DocWord], hyp_norms: &[String]) -> Vec<AlignOp> {
    let n = doc_words.len();
    let m = hyp_norms.len();
    let cols = m + 1;
    let gap_penalty = -1.0f32;

    let mut dp = vec![0.0f32; (n + 1) * cols];
    // 1 = diag (match/sub), 2 = up (delete doc word), 3 = left (insert hyp word)
    let mut back = vec![0u8; (n + 1) * cols];

    for i in 1..=n {
        dp[i * cols] = dp[(i - 1) * cols] + gap_penalty * 0.5;
        back[i * cols] = 2;
    }
    // Free leading gap along hyp axis (row 0 stays 0.0).
    for j in 1..=m {
        dp[j] = 0.0;
        back[j] = 3;
    }

    for i in 1..=n {
        let dw = &doc_words[i - 1].norm;
        let row = i * cols;
        let prev_row = (i - 1) * cols;
        for j in 1..=m {
            let (pair_score, _) = word_match_score(dw, &hyp_norms[j - 1]);
            let diag = dp[prev_row + j - 1] + pair_score;
            let del = dp[prev_row + j] + gap_penalty;
            let ins = dp[row + j - 1] + gap_penalty;

            if diag >= del && diag >= ins {
                dp[row + j] = diag;
                back[row + j] = 1;
            } else if del >= ins {
                dp[row + j] = del;
                back[row + j] = 2;
            } else {
                dp[row + j] = ins;
                back[row + j] = 3;
            }
        }
    }

    // Free trailing gap along hyp axis: pick the best cell in the last row (all doc words covered).
    let last_row = n * cols;
    let mut best_j = m;
    let mut best_score = dp[last_row + m];
    for j in 0..=m {
        if dp[last_row + j] > best_score {
            best_score = dp[last_row + j];
            best_j = j;
        }
    }

    // Also handle excerpt case where transcript only covers a slice of the chapter:
    // if global coverage score is poor, jump to the Smith-Waterman global maximum.
    let mut end_i = n;
    let mut end_j = best_j;
    if best_score < (n as f32) * 0.1 {
        let mut sw_max = f32::NEG_INFINITY;
        for i in 1..=n {
            let row = i * cols;
            for j in 1..=m {
                if dp[row + j] > sw_max {
                    sw_max = dp[row + j];
                    end_i = i;
                    end_j = j;
                }
            }
        }
    }

    let mut ops = Vec::with_capacity(end_i + end_j);
    let (mut i, mut j) = (end_i, end_j);
    while i > 0 || j > 0 {
        let step = back[i * cols + j];
        match step {
            1 => {
                let (score, sim) = word_match_score(&doc_words[i - 1].norm, &hyp_norms[j - 1]);
                if score > 0.0 || sim >= 0.65 {
                    ops.push(AlignOp::Match {
                        doc_i: i - 1,
                        hyp_j: j - 1,
                        sim,
                    });
                } else {
                    ops.push(AlignOp::Delete { _doc_i: i - 1 });
                    ops.push(AlignOp::Insert { _hyp_j: j - 1 });
                }
                i -= 1;
                j -= 1;
            }
            2 => {
                ops.push(AlignOp::Delete { _doc_i: i - 1 });
                i -= 1;
            }
            3 => {
                ops.push(AlignOp::Insert { _hyp_j: j - 1 });
                j -= 1;
            }
            _ => break,
        }
    }

    ops.reverse();
    ops
}

/// Memory-efficient banded monotonic DP for very long chapters (`n * m > FULL_DP_CELL_LIMIT`).
fn dp_align_banded(doc_words: &[DocWord], hyp_norms: &[String]) -> Vec<AlignOp> {
    let n = doc_words.len();
    let m = hyp_norms.len();
    let diff = n.abs_diff(m);
    let band = (diff + n / 10 + MIN_BAND_WIDTH).clamp(MIN_BAND_WIDTH, MAX_BAND_WIDTH);
    let gap_penalty = -1.0f32;
    let ratio = (m as f64) / (n.max(1) as f64);

    // Store row band bounds and compact traceback slice per row.
    let mut row_bounds: Vec<(usize, usize)> = Vec::with_capacity(n + 1);
    let mut back_rows: Vec<Vec<u8>> = Vec::with_capacity(n + 1);
    let mut prev_start = 0usize;
    let mut prev_dp: Vec<f32> = Vec::new();

    for i in 0..=n {
        let center = ((i as f64) * ratio).round() as usize;
        let j_start = center.saturating_sub(band);
        let j_end = (center + band).min(m);
        let width = j_end - j_start + 1;
        let mut cur_dp = vec![f32::NEG_INFINITY / 4.0; width];
        let mut cur_back = vec![0u8; width];

        if i == 0 {
            for col in 0..width {
                cur_dp[col] = 0.0;
                cur_back[col] = 3;
            }
        } else {
            let dw = &doc_words[i - 1].norm;
            for col in 0..width {
                let j = j_start + col;
                let mut best = f32::NEG_INFINITY / 4.0;
                let mut dir = 0u8;

                // Up (delete doc word)
                if let Some(pcol) = j.checked_sub(prev_start)
                    && pcol < prev_dp.len()
                {
                    let cand = prev_dp[pcol] + gap_penalty;
                    if cand > best {
                        best = cand;
                        dir = 2;
                    }
                }
                // Left (insert hyp word)
                if col > 0 {
                    let cand = cur_dp[col - 1] + gap_penalty;
                    if cand > best {
                        best = cand;
                        dir = 3;
                    }
                }
                // Diagonal (match/sub)
                if j > 0
                    && let Some(pcol) = (j - 1).checked_sub(prev_start)
                    && pcol < prev_dp.len()
                {
                    let (ps, _) = word_match_score(dw, &hyp_norms[j - 1]);
                    let cand = prev_dp[pcol] + ps;
                    if cand >= best {
                        best = cand;
                        dir = 1;
                    }
                }

                cur_dp[col] = best;
                cur_back[col] = dir;
            }
        }

        row_bounds.push((j_start, j_end));
        back_rows.push(cur_back);
        prev_start = j_start;
        prev_dp = cur_dp;
    }

    let (last_start, _) = row_bounds[n];
    let mut best_col = prev_dp.len().saturating_sub(1);
    let mut best_val = f32::NEG_INFINITY;
    for (col, &v) in prev_dp.iter().enumerate() {
        if v > best_val {
            best_val = v;
            best_col = col;
        }
    }

    let mut i = n;
    let mut j = last_start + best_col;
    let mut ops = Vec::with_capacity(n + m);
    while i > 0 || j > 0 {
        let (js, je) = row_bounds[i];
        if j < js || j > je {
            if i > 0 {
                ops.push(AlignOp::Delete { _doc_i: i - 1 });
                i -= 1;
            } else {
                ops.push(AlignOp::Insert { _hyp_j: j - 1 });
                j -= 1;
            }
            continue;
        }
        let step = back_rows[i][j - js];
        match step {
            1 if i > 0 && j > 0 => {
                let (score, sim) = word_match_score(&doc_words[i - 1].norm, &hyp_norms[j - 1]);
                if score > 0.0 || sim >= 0.65 {
                    ops.push(AlignOp::Match {
                        doc_i: i - 1,
                        hyp_j: j - 1,
                        sim,
                    });
                } else {
                    ops.push(AlignOp::Delete { _doc_i: i - 1 });
                    ops.push(AlignOp::Insert { _hyp_j: j - 1 });
                }
                i -= 1;
                j -= 1;
            }
            2 if i > 0 => {
                ops.push(AlignOp::Delete { _doc_i: i - 1 });
                i -= 1;
            }
            3 if j > 0 => {
                ops.push(AlignOp::Insert { _hyp_j: j - 1 });
                j -= 1;
            }
            _ => break,
        }
    }

    ops.reverse();
    ops
}
