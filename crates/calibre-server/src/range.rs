//! Strict RFC 9110 single-range HTTP `Range: bytes=...` parser.

/// Resolved inclusive byte range `[start, end]` within a resource of known length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

impl ByteRange {
    /// Exact number of bytes in this inclusive range.
    pub fn len(self) -> u64 {
        self.end - self.start + 1
    }

    /// Always `false`, because valid byte ranges contain at least one byte.
    pub fn is_empty(self) -> bool {
        false
    }

    /// Formats the `Content-Range` response header value for `total_len`.
    pub fn content_range_header(self, total_len: u64) -> String {
        format!("bytes {}-{}/{}", self.start, self.end, total_len)
    }
}

/// Reason a `Range` header cannot be satisfied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeError {
    Malformed,
    Unsatisfiable,
}

fn parse_ascii_u64(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

/// Parses a single HTTP byte-range specification against a resource of `total_len` bytes.
///
/// Supports:
/// - `bytes=start-end` (inclusive; clamps `end` to `total_len - 1` when `start < total_len`)
/// - `bytes=start-` (open-ended through `total_len - 1`)
/// - `bytes=-suffix` (last `suffix` bytes, clamped to full resource if `suffix >= total_len`)
pub fn parse_byte_range(raw_header: &str, total_len: u64) -> Result<ByteRange, RangeError> {
    let trimmed = raw_header.trim();
    if trimmed.len() < 6 || !trimmed[..6].eq_ignore_ascii_case("bytes=") {
        return Err(RangeError::Malformed);
    }
    let spec = trimmed[6..].trim();
    if spec.is_empty() || spec.contains(',') {
        return Err(RangeError::Malformed);
    }
    let Some((start_str, end_str)) = spec.split_once('-') else {
        return Err(RangeError::Malformed);
    };
    if end_str.contains('-') {
        return Err(RangeError::Malformed);
    }

    if start_str.is_empty() {
        let suffix = parse_ascii_u64(end_str).ok_or(RangeError::Malformed)?;
        if suffix == 0 || total_len == 0 {
            return Err(RangeError::Unsatisfiable);
        }
        let start = total_len.saturating_sub(suffix);
        return Ok(ByteRange {
            start,
            end: total_len - 1,
        });
    }

    let start = parse_ascii_u64(start_str).ok_or(RangeError::Malformed)?;
    if total_len == 0 || start >= total_len {
        return Err(RangeError::Unsatisfiable);
    }

    let end = if end_str.is_empty() {
        total_len - 1
    } else {
        let requested_end = parse_ascii_u64(end_str).ok_or(RangeError::Malformed)?;
        if requested_end < start {
            return Err(RangeError::Unsatisfiable);
        }
        requested_end.min(total_len - 1)
    };

    Ok(ByteRange { start, end })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_explicit_open_and_suffix_ranges() {
        assert_eq!(
            parse_byte_range("bytes=0-9", 100),
            Ok(ByteRange { start: 0, end: 9 })
        );
        assert_eq!(
            parse_byte_range("bytes=10-500", 100),
            Ok(ByteRange { start: 10, end: 99 })
        );
        assert_eq!(
            parse_byte_range("bytes=80-", 100),
            Ok(ByteRange { start: 80, end: 99 })
        );
        assert_eq!(
            parse_byte_range("bytes=-16", 100),
            Ok(ByteRange { start: 84, end: 99 })
        );
        assert_eq!(
            parse_byte_range("bytes=-500", 100),
            Ok(ByteRange { start: 0, end: 99 })
        );
        assert_eq!(
            parse_byte_range("BYTES=5-5", 10),
            Ok(ByteRange { start: 5, end: 5 })
        );
    }

    #[test]
    fn rejects_invalid_and_unsatisfiable_ranges() {
        assert_eq!(parse_byte_range("bytes=100-110", 100), Err(RangeError::Unsatisfiable));
        assert_eq!(parse_byte_range("bytes=100-", 100), Err(RangeError::Unsatisfiable));
        assert_eq!(parse_byte_range("bytes=20-10", 100), Err(RangeError::Unsatisfiable));
        assert_eq!(parse_byte_range("bytes=-0", 100), Err(RangeError::Unsatisfiable));
        assert_eq!(parse_byte_range("bytes=0-0", 0), Err(RangeError::Unsatisfiable));
        assert_eq!(parse_byte_range("bytes=-5", 0), Err(RangeError::Unsatisfiable));
        assert_eq!(parse_byte_range("bytes=abc", 100), Err(RangeError::Malformed));
        assert_eq!(parse_byte_range("bytes=+1-5", 100), Err(RangeError::Malformed));
        assert_eq!(parse_byte_range("bytes=0-1,2-3", 100), Err(RangeError::Malformed));
        assert_eq!(parse_byte_range("items=0-5", 100), Err(RangeError::Malformed));
        assert_eq!(parse_byte_range("bytes=1-2-3", 100), Err(RangeError::Malformed));
        assert_eq!(parse_byte_range("bytes=-", 100), Err(RangeError::Malformed));
    }
}
