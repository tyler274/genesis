//! Steam Rich Presence token formatting for Reading, Listening, Directing, and Musical modes.

use std::collections::BTreeMap;

use genesis_reader::Edition;
use genesis_studio::StudioPhase;

/// User-facing application title used in Steam Rich Presence and store metadata.
pub const BRAND_TITLE: &str = "Genesis: As I've Written";

/// Short user-facing application name.
pub const BRAND_SHORT_NAME: &str = "Genesis";

/// Maximum safe byte length for a Steam Rich Presence value.
const MAX_VALUE_LEN: usize = 250;

/// User activity reported to Steam Rich Presence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RichPresenceActivity {
    Reading {
        book_title: String,
        chapter: Option<String>,
        progress_pct: Option<u8>,
    },
    Listening {
        book_title: String,
        edition: Edition,
        progress_pct: Option<u8>,
    },
    DirectingAudiobook {
        book_title: String,
        phase: StudioPhase,
        completed: usize,
        total: usize,
    },
    PerformingMusical {
        title: String,
        act: Option<String>,
        cue_index: Option<usize>,
    },
}

/// Formatter producing Steam `steam_display` tokens and key/value Rich Presence payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichPresence {
    activity: RichPresenceActivity,
}

impl RichPresence {
    pub fn new(activity: RichPresenceActivity) -> Self {
        Self { activity }
    }

    pub fn reading(
        book_title: impl Into<String>,
        chapter: Option<String>,
        progress_pct: Option<u8>,
    ) -> Self {
        Self::new(RichPresenceActivity::Reading {
            book_title: book_title.into(),
            chapter,
            progress_pct,
        })
    }

    pub fn listening(
        book_title: impl Into<String>,
        edition: Edition,
        progress_pct: Option<u8>,
    ) -> Self {
        Self::new(RichPresenceActivity::Listening {
            book_title: book_title.into(),
            edition,
            progress_pct,
        })
    }

    pub fn directing_audiobook(
        book_title: impl Into<String>,
        phase: StudioPhase,
        completed: usize,
        total: usize,
    ) -> Self {
        Self::new(RichPresenceActivity::DirectingAudiobook {
            book_title: book_title.into(),
            phase,
            completed,
            total,
        })
    }

    pub fn performing_musical(
        title: impl Into<String>,
        act: Option<String>,
        cue_index: Option<usize>,
    ) -> Self {
        Self::new(RichPresenceActivity::PerformingMusical {
            title: title.into(),
            act,
            cue_index,
        })
    }

    /// Returns the underlying activity descriptor.
    pub fn activity(&self) -> &RichPresenceActivity {
        &self.activity
    }

    /// Returns the canonical Steam localization token matching `store-metadata.json`.
    pub const fn display_token(&self) -> &'static str {
        match &self.activity {
            RichPresenceActivity::Reading { .. } => "#Status_Reading",
            RichPresenceActivity::Listening { .. } => "#Status_Listening",
            RichPresenceActivity::DirectingAudiobook { .. } => "#Status_DirectingAudiobook",
            RichPresenceActivity::PerformingMusical { .. } => "#Status_PerformingMusical",
        }
    }

    /// Produces the Steam Rich Presence key/value map ready for `ISteamFriends::SetRichPresence`.
    pub fn to_steam_tokens(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        map.insert("steam_display".to_string(), self.display_token().to_string());
        map.insert("app".to_string(), BRAND_SHORT_NAME.to_string());

        match &self.activity {
            RichPresenceActivity::Reading {
                book_title,
                chapter,
                progress_pct,
            } => {
                map.insert("title".to_string(), sanitize_value(book_title));
                if let Some(ch) = chapter.as_deref().filter(|s| !s.trim().is_empty()) {
                    map.insert("chapter".to_string(), sanitize_value(ch));
                }
                if let Some(pct) = progress_pct {
                    map.insert("progress".to_string(), format!("{}%", (*pct).min(100)));
                }
            }
            RichPresenceActivity::Listening {
                book_title,
                edition,
                progress_pct,
            } => {
                map.insert("title".to_string(), sanitize_value(book_title));
                map.insert("edition".to_string(), edition.as_str().to_string());
                if let Some(pct) = progress_pct {
                    map.insert("progress".to_string(), format!("{}%", (*pct).min(100)));
                }
            }
            RichPresenceActivity::DirectingAudiobook {
                book_title,
                phase,
                completed,
                total,
            } => {
                map.insert("title".to_string(), sanitize_value(book_title));
                map.insert("phase".to_string(), phase.as_str().to_string());
                map.insert("progress".to_string(), format!("{completed}/{total}"));
            }
            RichPresenceActivity::PerformingMusical {
                title,
                act,
                cue_index,
            } => {
                map.insert("title".to_string(), sanitize_value(title));
                if let Some(a) = act.as_deref().filter(|s| !s.trim().is_empty()) {
                    map.insert("act".to_string(), sanitize_value(a));
                }
                if let Some(idx) = cue_index {
                    map.insert("cue".to_string(), idx.to_string());
                }
            }
        }

        map
    }

    /// Formats a human-readable single-line fallback summary for logs and overlays.
    pub fn fallback_summary(&self) -> String {
        match &self.activity {
            RichPresenceActivity::Reading {
                book_title,
                chapter,
                progress_pct,
            } => {
                let mut parts = vec![format!("Reading {}", sanitize_value(book_title))];
                if let Some(ch) = chapter.as_deref().filter(|s| !s.trim().is_empty()) {
                    parts.push(sanitize_value(ch));
                }
                if let Some(pct) = progress_pct {
                    parts.push(format!("{}%", (*pct).min(100)));
                }
                parts.join(" · ")
            }
            RichPresenceActivity::Listening {
                book_title,
                edition,
                progress_pct,
            } => {
                let mut parts = vec![
                    format!("Listening to {}", sanitize_value(book_title)),
                    format!("{} edition", edition.as_str()),
                ];
                if let Some(pct) = progress_pct {
                    parts.push(format!("{}%", (*pct).min(100)));
                }
                parts.join(" · ")
            }
            RichPresenceActivity::DirectingAudiobook {
                book_title,
                phase,
                completed,
                total,
            } => format!(
                "Directing {} · {} ({completed}/{total})",
                sanitize_value(book_title),
                phase.as_str()
            ),
            RichPresenceActivity::PerformingMusical {
                title,
                act,
                cue_index,
            } => {
                let mut parts = vec![format!("Performing {}", sanitize_value(title))];
                if let Some(a) = act.as_deref().filter(|s| !s.trim().is_empty()) {
                    parts.push(sanitize_value(a));
                }
                if let Some(idx) = cue_index {
                    parts.push(format!("Cue {idx}"));
                }
                parts.join(" · ")
            }
        }
    }
}

fn sanitize_value(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.len() <= MAX_VALUE_LEN {
        return collapsed;
    }
    let mut end = MAX_VALUE_LEN;
    while !collapsed.is_char_boundary(end) {
        end -= 1;
    }
    collapsed[..end].to_string()
}
