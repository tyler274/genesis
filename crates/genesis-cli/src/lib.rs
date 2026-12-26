#![deny(warnings)]
//! Shared CLI helpers for `genesis-db`, `genesis-convert`, and `genesis-audiobook`.

pub mod tier2;

use std::collections::BTreeMap;

use anyhow::{Result, bail};

/// Parse a Calibre-style ID list such as `"1,3,5-8"`.
///
/// Following Python Calibre `calibredb remove` semantics, ranges `a-b` are
/// half-open (`[a, b)`), matching `calibredb remove --help`.
pub fn parse_id_list(spec: &str) -> Result<Vec<i64>> {
    let mut ids = Vec::new();
    for part in spec.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((start_s, end_s)) = trimmed.split_once('-') {
            let start: i64 = start_s
                .trim()
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid start book id in range '{trimmed}'"))?;
            let end: i64 = end_s
                .trim()
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid end book id in range '{trimmed}'"))?;
            if end <= start {
                bail!("invalid book id range '{trimmed}': end must be greater than start");
            }
            for id in start..end {
                ids.push(id);
            }
        } else {
            let id: i64 = trimmed
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid book id '{trimmed}'"))?;
            ids.push(id);
        }
    }
    Ok(ids)
}

/// Split a Calibre author string on `&` into trimmed non-empty author names.
pub fn split_authors(raw: &str) -> Vec<String> {
    raw.split('&')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Split a comma-separated list into trimmed non-empty items.
pub fn split_csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Parse a single identifier spec `"scheme:value"`.
pub fn parse_identifier(spec: &str) -> Result<(String, String)> {
    let Some((scheme, value)) = spec.split_once(':') else {
        bail!("invalid identifier '{spec}'; expected 'scheme:value'");
    };
    let scheme = scheme.trim().to_ascii_lowercase();
    let value = value.trim().to_string();
    if scheme.is_empty() {
        bail!("identifier scheme cannot be empty in '{spec}'");
    }
    Ok((scheme, value))
}

/// Parse comma-separated identifiers `"isbn:123,doi:10.1/x"`.
pub fn parse_identifiers_csv(raw: &str) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for item in split_csv(raw) {
        let (k, v) = parse_identifier(&item)?;
        if !v.is_empty() {
            map.insert(k, v);
        }
    }
    Ok(map)
}

/// Sanitize a filename segment to safe ASCII characters for export paths.
pub fn sanitize_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '.') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim().trim_matches('.');
    if trimmed.is_empty() {
        "book".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ids_and_half_open_ranges() {
        assert_eq!(parse_id_list("1,3,5-8").unwrap(), vec![1, 3, 5, 6, 7]);
        assert!(parse_id_list("8-5").is_err());
        assert!(parse_id_list("abc").is_err());
    }

    #[test]
    fn sanitizes_filenames() {
        assert_eq!(sanitize_filename("Book: Vol. 1/2"), "Book_ Vol. 1_2");
        assert_eq!(sanitize_filename("..."), "book");
    }
}
