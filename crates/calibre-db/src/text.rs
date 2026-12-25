//! Calibre-compatible title/author sorting and filesystem naming helpers.

use chrono::Utc;

const PATH_LIMIT: usize = 100;
const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];
const TITLE_ARTICLES: &[&str] = &["a ", "the ", "an "];
const AUTHOR_SUFFIXES: &[&str] = &[
    "jr", "jr.", "sr", "sr.", "ii", "iii", "iv", "v", "phd", "md", "esq", "esq.",
];
const AUTHOR_COPY_WORDS: &[&str] = &[
    "academy",
    "agency",
    "assoc",
    "association",
    "bureau",
    "co",
    "collective",
    "commission",
    "committee",
    "company",
    "consortium",
    "corp",
    "corporation",
    "council",
    "department",
    "editions",
    "editors",
    "federation",
    "foundation",
    "gmbh",
    "guild",
    "inc",
    "institute",
    "library",
    "limited",
    "llc",
    "llp",
    "ltd",
    "ministry",
    "museum",
    "organisation",
    "organization",
    "partners",
    "plc",
    "press",
    "publications",
    "publishing",
    "society",
    "studio",
    "studios",
    "syndicate",
    "university",
];

/// Compute Calibre's `title_sort` value (moves leading English articles to the end).
pub fn title_sort(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_lowercase();
    for article in TITLE_ARTICLES {
        if lower.starts_with(article) {
            let rest = trimmed[article.len()..].trim();
            let art = trimmed[..article.len()].trim();
            if !rest.is_empty() {
                return format!("{rest}, {art}");
            }
        }
    }
    trimmed.to_string()
}

/// Compute Calibre's `author_to_author_sort` value for a single author name.
///
/// Preserves corporate/organizational authors unchanged (matching upstream Calibre
/// `author_sort_copy_words`, e.g. `"National Geographic Society"`).
pub fn author_to_author_sort(author: &str) -> String {
    let trimmed = author.trim();
    if trimmed.is_empty() || trimmed.contains(',') {
        return trimmed.to_string();
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    if tokens.len() <= 1 {
        return trimmed.to_string();
    }
    if tokens.iter().any(|tok| {
        let norm = tok.trim_end_matches(['.', ',', ';', ':']).to_lowercase();
        AUTHOR_COPY_WORDS.contains(&norm.as_str())
    }) {
        return trimmed.to_string();
    }
    let mut last_idx = tokens.len() - 1;
    let mut suffix: Option<&str> = None;
    if tokens.len() >= 3
        && AUTHOR_SUFFIXES.contains(&tokens[last_idx].to_lowercase().as_str())
    {
        suffix = Some(tokens[last_idx]);
        last_idx -= 1;
    }
    let last = tokens[last_idx];
    let first = tokens[..last_idx].join(" ");
    match suffix {
        Some(suf) => format!("{last}, {first} {suf}"),
        None => format!("{last}, {first}"),
    }
}

/// Compute Calibre's combined `author_sort` string for multiple authors.
pub fn authors_to_sort(authors: &[String]) -> String {
    if authors.is_empty() {
        return "Unknown".to_string();
    }
    authors
        .iter()
        .map(|a| author_to_author_sort(a))
        .collect::<Vec<_>>()
        .join(" & ")
}

/// Sanitize a string into a safe ASCII filename component matching Calibre conventions.
pub fn ascii_filename(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last_was_space = false;
    for ch in input.chars() {
        let mapped = match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'..='\x1f' => '_',
            c if c.is_ascii() => c,
            c => match transliterate_char(c) {
                Some(s) => {
                    out.push_str(s);
                    last_was_space = false;
                    continue;
                }
                None => '_',
            },
        };
        if mapped.is_whitespace() {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
        } else {
            out.push(mapped);
            last_was_space = false;
        }
    }
    let trimmed = out.trim().trim_end_matches([' ', '.']);
    if trimmed.is_empty() {
        "Unknown".to_string()
    } else {
        trimmed.to_string()
    }
}

fn transliterate_char(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => "a",
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => "A",
        'è' | 'é' | 'ê' | 'ë' => "e",
        'È' | 'É' | 'Ê' | 'Ë' => "E",
        'ì' | 'í' | 'î' | 'ï' => "i",
        'Ì' | 'Í' | 'Î' | 'Ï' => "I",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => "o",
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' => "O",
        'ù' | 'ú' | 'û' | 'ü' => "u",
        'Ù' | 'Ú' | 'Û' | 'Ü' => "U",
        'ñ' => "n",
        'Ñ' => "N",
        'ç' => "c",
        'Ç' => "C",
        'ß' => "ss",
        '’' | '‘' => "'",
        '“' | '”' => "'",
        '–' | '—' => "-",
        _ => return None,
    })
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// Construct Calibre's relative book directory path: `<Author>/<Title> (<id>)`.
pub fn construct_path_name(book_id: i64, title: &str, author: &str) -> String {
    let id_suffix = format!(" ({book_id})");
    let limit = PATH_LIMIT.saturating_sub(id_suffix.len() / 2 + 2);
    let mut author_dir = truncate_chars(&ascii_filename(author), limit);
    while author_dir.ends_with([' ', '.']) {
        author_dir.pop();
    }
    if author_dir.is_empty() {
        author_dir = "Unknown".to_string();
    }
    if WINDOWS_RESERVED.contains(&author_dir.to_ascii_uppercase().as_str()) {
        author_dir.push('w');
    }

    let mut title_dir = truncate_chars(&ascii_filename(title.trim_start()), limit);
    while title_dir.ends_with([' ', '.']) {
        title_dir.pop();
    }
    if title_dir.is_empty() {
        title_dir = truncate_chars("Unknown", limit);
    }

    format!("{author_dir}/{title_dir}{id_suffix}")
}

/// Construct Calibre's book format basename (without `.ext`): `<Title> - <Author>`.
pub fn construct_file_name(title: &str, author: &str, ext_len: usize) -> String {
    let ext_len = ext_len.max(14);
    let limit = (PATH_LIMIT.saturating_sub(ext_len + 2) / 2).max(5);
    let author_part = truncate_chars(&ascii_filename(author), limit);
    let mut title_part = truncate_chars(&ascii_filename(title.trim_start()), limit);
    while title_part.ends_with(' ') {
        title_part.pop();
    }
    if title_part.is_empty() {
        title_part = truncate_chars("Unknown", limit);
    }
    let mut name = format!("{title_part} - {author_part}");
    while name.ends_with('.') {
        name.pop();
    }
    if name.is_empty() {
        "Unknown".to_string()
    } else {
        name
    }
}

/// Current UTC timestamp formatted the way Calibre stores it in `metadata.db`.
pub fn now_timestamp() -> String {
    Utc::now().format("%Y-%m-%d %H:%M:%S%.6f+00:00").to_string()
}

/// Default Calibre sentinel pubdate string.
pub fn default_pubdate() -> String {
    "0101-01-01 00:00:00+00:00".to_string()
}
