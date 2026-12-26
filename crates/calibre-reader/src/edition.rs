use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::ReaderError;

/// Audiobook edition corresponding to a distinct narration recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edition {
    Faithful,
    Study,
}

impl Edition {
    pub const ALL: [Edition; 2] = [Edition::Faithful, Edition::Study];

    pub fn as_str(self) -> &'static str {
        match self {
            Edition::Faithful => "faithful",
            Edition::Study => "study",
        }
    }

    pub fn other(self) -> Edition {
        match self {
            Edition::Faithful => Edition::Study,
            Edition::Study => Edition::Faithful,
        }
    }
}

impl fmt::Display for Edition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Edition {
    type Err = ReaderError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "faithful" => Ok(Edition::Faithful),
            "study" => Ok(Edition::Study),
            other => Err(ReaderError::InvalidEdition(other.to_owned())),
        }
    }
}

/// Stable book identity used to namespace durable read-along artifacts.
///
/// Keyed strictly by library UUID and book UUID (plus optional source-ebook
/// fingerprint when isolating evidence bundles across book revisions), never
/// by filesystem path or filename.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct BookKey {
    pub library_uuid: String,
    pub book_uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_fingerprint: Option<String>,
}

impl BookKey {
    pub fn new(library_uuid: impl Into<String>, book_uuid: impl Into<String>) -> Self {
        Self {
            library_uuid: library_uuid.into(),
            book_uuid: book_uuid.into(),
            source_fingerprint: None,
        }
    }

    pub fn with_fingerprint(
        library_uuid: impl Into<String>,
        book_uuid: impl Into<String>,
        source_fingerprint: impl Into<String>,
    ) -> Self {
        Self {
            library_uuid: library_uuid.into(),
            book_uuid: book_uuid.into(),
            source_fingerprint: Some(source_fingerprint.into()),
        }
    }

    /// Deterministic SHA-256 directory id for storing evidence and rebuilt indexes.
    pub fn folder_id(&self) -> String {
        let payload = match &self.source_fingerprint {
            Some(fp) => serde_json::json!([self.library_uuid, self.book_uuid, fp]),
            None => serde_json::json!([self.library_uuid, self.book_uuid]),
        };
        let encoded = payload.to_string();
        let mut hasher = Sha256::new();
        hasher.update(encoded.as_bytes());
        hex_lower(&hasher.finalize())[..24].to_owned()
    }
}

pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}
