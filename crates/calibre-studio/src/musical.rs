//! WASM-safe public-domain musical DTOs, OmniVoice non-verbal tags, libretto parser,
//! and [`StudioSession`] conversion for interactive direction and A/B take editing.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::dto::{
    Baseline, CastMember, ChunkStatus, CueNode, CueSpec, DirectionConfig, Mood, Pace,
};
use crate::session::{StudioError, StudioSession, name_key};

/// Dramatic or musical classification of a cue or musical number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CueKind {
    #[default]
    Narration,
    Dialogue,
    SongSolo,
    Duet,
    Chorus,
    StageDirection,
}

impl CueKind {
    pub const ALL: &'static [CueKind] = &[
        CueKind::Narration,
        CueKind::Dialogue,
        CueKind::SongSolo,
        CueKind::Duet,
        CueKind::Chorus,
        CueKind::StageDirection,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            CueKind::Narration => "narration",
            CueKind::Dialogue => "dialogue",
            CueKind::SongSolo => "song_solo",
            CueKind::Duet => "duet",
            CueKind::Chorus => "chorus",
            CueKind::StageDirection => "stage_direction",
        }
    }

    /// Returns `true` when this cue represents sung musical material.
    pub const fn is_musical(self) -> bool {
        matches!(self, CueKind::SongSolo | CueKind::Duet | CueKind::Chorus)
    }
}

impl fmt::Display for CueKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CueKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "narration" => Ok(CueKind::Narration),
            "dialogue" => Ok(CueKind::Dialogue),
            "song_solo" | "song-solo" | "solo" | "song" => Ok(CueKind::SongSolo),
            "duet" => Ok(CueKind::Duet),
            "chorus" | "ensemble" => Ok(CueKind::Chorus),
            "stage_direction" | "stage-direction" | "direction" => Ok(CueKind::StageDirection),
            other => Err(format!("unsupported cue kind '{other}'")),
        }
    }
}

/// OmniVoice's 13 inline non-verbal expression tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NonVerbalTag {
    Laughter,
    Sigh,
    ConfirmationEn,
    QuestionEn,
    QuestionAh,
    QuestionOh,
    QuestionEi,
    QuestionYi,
    SurpriseAh,
    SurpriseOh,
    SurpriseWa,
    SurpriseYo,
    DissatisfactionHnn,
}

impl NonVerbalTag {
    pub const ALL: &'static [NonVerbalTag] = &[
        NonVerbalTag::Laughter,
        NonVerbalTag::Sigh,
        NonVerbalTag::ConfirmationEn,
        NonVerbalTag::QuestionEn,
        NonVerbalTag::QuestionAh,
        NonVerbalTag::QuestionOh,
        NonVerbalTag::QuestionEi,
        NonVerbalTag::QuestionYi,
        NonVerbalTag::SurpriseAh,
        NonVerbalTag::SurpriseOh,
        NonVerbalTag::SurpriseWa,
        NonVerbalTag::SurpriseYo,
        NonVerbalTag::DissatisfactionHnn,
    ];

    /// Returns the exact OmniVoice inline bracketed token (e.g. `"[laughter]"`).
    pub const fn as_tag(self) -> &'static str {
        match self {
            NonVerbalTag::Laughter => "[laughter]",
            NonVerbalTag::Sigh => "[sigh]",
            NonVerbalTag::ConfirmationEn => "[confirmation-en]",
            NonVerbalTag::QuestionEn => "[question-en]",
            NonVerbalTag::QuestionAh => "[question-ah]",
            NonVerbalTag::QuestionOh => "[question-oh]",
            NonVerbalTag::QuestionEi => "[question-ei]",
            NonVerbalTag::QuestionYi => "[question-yi]",
            NonVerbalTag::SurpriseAh => "[surprise-ah]",
            NonVerbalTag::SurpriseOh => "[surprise-oh]",
            NonVerbalTag::SurpriseWa => "[surprise-wa]",
            NonVerbalTag::SurpriseYo => "[surprise-yo]",
            NonVerbalTag::DissatisfactionHnn => "[dissatisfaction-hnn]",
        }
    }

    /// Parses a single bracketed tag token (e.g. `"[sigh]"` or `"sigh"`).
    pub fn parse_tag(token: &str) -> Option<Self> {
        let trimmed = token.trim();
        let inner = trimmed
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(trimmed);
        match inner.to_ascii_lowercase().as_str() {
            "laughter" => Some(NonVerbalTag::Laughter),
            "sigh" => Some(NonVerbalTag::Sigh),
            "confirmation-en" => Some(NonVerbalTag::ConfirmationEn),
            "question-en" => Some(NonVerbalTag::QuestionEn),
            "question-ah" => Some(NonVerbalTag::QuestionAh),
            "question-oh" => Some(NonVerbalTag::QuestionOh),
            "question-ei" => Some(NonVerbalTag::QuestionEi),
            "question-yi" => Some(NonVerbalTag::QuestionYi),
            "surprise-ah" => Some(NonVerbalTag::SurpriseAh),
            "surprise-oh" => Some(NonVerbalTag::SurpriseOh),
            "surprise-wa" => Some(NonVerbalTag::SurpriseWa),
            "surprise-yo" => Some(NonVerbalTag::SurpriseYo),
            "dissatisfaction-hnn" => Some(NonVerbalTag::DissatisfactionHnn),
            _ => None,
        }
    }

    /// Extracts all known OmniVoice non-verbal tags appearing in `text`, in order.
    pub fn extract_from_text(text: &str) -> Vec<Self> {
        let mut out = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find('[') {
            let after_open = &rest[open + 1..];
            let Some(close_rel) = after_open.find(']') else {
                break;
            };
            let candidate = &after_open[..close_rel];
            if let Some(tag) = Self::parse_tag(candidate) {
                out.push(tag);
            }
            rest = &after_open[close_rel + 1..];
        }
        out
    }

    /// Removes all OmniVoice inline non-verbal tags from `text` for engines that do not
    /// support them natively, normalizing collapsed whitespace.
    pub fn strip_for_fallback(text: &str) -> String {
        let mut stripped = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(open) = rest.find('[') {
            stripped.push_str(&rest[..open]);
            let after_open = &rest[open + 1..];
            let Some(close_rel) = after_open.find(']') else {
                stripped.push_str(&rest[open..]);
                rest = "";
                break;
            };
            let candidate = &after_open[..close_rel];
            if Self::parse_tag(candidate).is_none() {
                stripped.push_str(&rest[open..open + 1 + close_rel + 1]);
            } else {
                stripped.push(' ');
            }
            rest = &after_open[close_rel + 1..];
        }
        stripped.push_str(rest);
        collapse_whitespace(&stripped)
    }
}

impl fmt::Display for NonVerbalTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_tag())
    }
}

impl FromStr for NonVerbalTag {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_tag(s).ok_or_else(|| format!("unsupported non-verbal tag '{s}'"))
    }
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            if matches!(ch, ',' | '.' | '!' | '?' | ';' | ':') && out.ends_with(' ') {
                out.pop();
            }
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Musical direction metadata attached to a [`MusicalCue`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MusicalCueMeta {
    pub kind: CueKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo_bpm: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_signature: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch_contour: Vec<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub harmony_voices: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accompaniment_cue: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub non_verbal_tags: Vec<NonVerbalTag>,
}

impl MusicalCueMeta {
    pub fn plain(kind: CueKind) -> Self {
        Self {
            kind,
            tempo_bpm: None,
            key_signature: None,
            pitch_contour: Vec::new(),
            harmony_voices: Vec::new(),
            accompaniment_cue: None,
            non_verbal_tags: Vec::new(),
        }
    }
}

/// A single directed spoken, sung, or stage-direction cue inside a [`MusicalNumber`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MusicalCue {
    pub id: String,
    pub scene: String,
    pub speaker: String,
    pub text: String,
    #[serde(default)]
    pub mood: Mood,
    #[serde(default)]
    pub intensity: u8,
    #[serde(default)]
    pub pace: Pace,
    #[serde(default)]
    pub pause_ms: u32,
    pub meta: MusicalCueMeta,
    pub source_start: usize,
    pub source_end: usize,
    pub source_utf16_start: usize,
    pub source_utf16_end: usize,
}

/// A song, duet, chorus, recitative, or spoken scene segment within a [`MusicalAct`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MusicalNumber {
    pub id: String,
    pub title: String,
    pub kind: CueKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo_bpm: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_signature: Option<String>,
    #[serde(default)]
    pub cues: Vec<MusicalCue>,
}

/// An act containing scenes and ordered [`MusicalNumber`] entries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MusicalAct {
    pub number: usize,
    pub title: String,
    #[serde(default)]
    pub scenes: Vec<String>,
    #[serde(default)]
    pub numbers: Vec<MusicalNumber>,
}

/// Full parsed public-domain musical score ready for editing and multi-track rendering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MusicalScore {
    pub title: String,
    #[serde(default)]
    pub cast: BTreeMap<String, CastMember>,
    #[serde(default)]
    pub acts: Vec<MusicalAct>,
}

impl MusicalScore {
    /// Returns every [`MusicalCue`] across all acts and numbers in performance order.
    pub fn all_cues(&self) -> Vec<&MusicalCue> {
        let mut out = Vec::new();
        for act in &self.acts {
            for num in &act.numbers {
                out.extend(num.cues.iter());
            }
        }
        out
    }

    /// Total number of cues across the score.
    pub fn cue_count(&self) -> usize {
        self.acts
            .iter()
            .flat_map(|a| a.numbers.iter())
            .map(|n| n.cues.len())
            .sum()
    }

    /// Converts this score into a validated, WASM-safe [`StudioSession`] ready for
    /// interactive cue editing, A/B take comparison, and lossless undo/redo.
    pub fn to_studio_session(&self) -> Result<StudioSession, StudioError> {
        let mut session = StudioSession::new(&self.title, DirectionConfig::default());
        session.job_id = format!("musical-{}", slugify(&self.title));
        session.cast = self.cast.clone();

        let mut global_index = 0usize;
        for act in &self.acts {
            let chapter_index = act.number.saturating_sub(1);
            for number in &act.numbers {
                for mc in &number.cues {
                    let mut cue = CueSpec::neutral(&mc.id, &mc.scene);
                    cue.speaker = mc.speaker.clone();
                    cue.mood = mc.mood;
                    cue.intensity = mc.intensity.min(2);
                    cue.pace = mc.pace;
                    cue.pause_ms = mc.pause_ms;

                    session.cues.push(CueNode {
                        chunk_id: mc.id.clone(),
                        chapter_index,
                        chapter_title: act.title.clone(),
                        scene: mc.scene.clone(),
                        index: global_index,
                        is_dialogue: !matches!(
                            mc.meta.kind,
                            CueKind::Narration | CueKind::StageDirection
                        ),
                        turn: if mc.speaker == "narrator" {
                            String::new()
                        } else {
                            mc.speaker.clone()
                        },
                        text: mc.text.clone(),
                        source_start: mc.source_start,
                        source_end: mc.source_end,
                        source_utf16_start: mc.source_utf16_start,
                        source_utf16_end: mc.source_utf16_end,
                        cue,
                        status: ChunkStatus::Pending,
                        reason: String::new(),
                        takes: Vec::new(),
                        active_take: 0,
                        user_override: false,
                    });
                    global_index += 1;
                }
            }
        }

        session.validate_invariants()?;
        Ok(session)
    }
}

fn slugify(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut prev_dash = true;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    if out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "score".to_string()
    } else {
        out
    }
}

fn title_case_speaker(raw: &str) -> String {
    raw.split_whitespace()
        .map(|word| {
            word.split('-')
                .map(|part| {
                    let mut chars = part.chars();
                    match chars.next() {
                        Some(first) => {
                            let mut s = first.to_uppercase().collect::<String>();
                            s.push_str(&chars.as_str().to_lowercase());
                            s
                        }
                        None => String::new(),
                    }
                })
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn infer_baseline(speaker_id: &str) -> Baseline {
    let lower = speaker_id.to_ascii_lowercase();
    if lower.contains("general")
        || lower.contains("sergeant")
        || lower.contains("captain")
        || lower.contains("judge")
        || lower.contains("admiral")
    {
        Baseline::Measured
    } else if lower.contains("king")
        || lower.contains("pirate")
        || lower.contains("bass")
        || lower.contains("chorus")
        || lower.contains("policemen")
    {
        Baseline::Low
    } else if lower.contains("mabel")
        || lower.contains("edith")
        || lower.contains("kate")
        || lower.contains("isabel")
        || lower.contains("all")
    {
        Baseline::Bright
    } else {
        Baseline::Neutral
    }
}

fn infer_style(speaker_id: &str) -> String {
    let lower = speaker_id.to_ascii_lowercase();
    if lower.contains("major-general") {
        "crisp patter baritone".to_string()
    } else if lower.contains("pirate king") {
        "booming theatrical bass-baritone".to_string()
    } else if lower.contains("mabel") {
        "bright agile soprano".to_string()
    } else if lower.contains("frederic") {
        "earnest lyric tenor".to_string()
    } else if lower.contains("chorus") || lower == "all" {
        "full operetta ensemble".to_string()
    } else {
        "clear theatrical operetta voice".to_string()
    }
}

fn ensure_cast_member(cast: &mut BTreeMap<String, CastMember>, raw_name: &str) -> String {
    let trimmed = raw_name.trim().trim_matches(|c: char| matches!(c, '.' | ':' | '—' | '-'));
    let pretty = title_case_speaker(trimmed);
    let key = name_key(&pretty);
    if key.is_empty() || key == "narrator" {
        return "narrator".to_string();
    }
    let bounded = if pretty.chars().count() > 64 {
        pretty.chars().take(64).collect::<String>()
    } else {
        pretty
    };
    let bounded_key = name_key(&bounded);
    if let Some(existing) = cast.keys().find(|k| name_key(k) == bounded_key) {
        return existing.clone();
    }
    let mut member = CastMember::new(bounded.clone(), infer_baseline(&bounded));
    member.style = Some(infer_style(&bounded));
    cast.insert(bounded.clone(), member);
    bounded
}

fn parse_roman(token: &str) -> Option<usize> {
    let upper = token.trim().to_ascii_uppercase();
    if let Ok(n) = upper.parse::<usize>()
        && n > 0
    {
        return Some(n);
    }
    let mut total = 0isize;
    let mut prev = 0isize;
    for ch in upper.chars().rev() {
        let val = match ch {
            'I' => 1,
            'V' => 5,
            'X' => 10,
            'L' => 50,
            'C' => 100,
            _ => return None,
        };
        if val < prev {
            total -= val;
        } else {
            total += val;
            prev = val;
        }
    }
    if total > 0 { Some(total as usize) } else { None }
}

fn parse_act_header(line: &str) -> Option<(usize, String)> {
    let trimmed = line.trim();
    let rest = trimmed
        .strip_prefix("ACT ")
        .or_else(|| trimmed.strip_prefix("Act "))?;
    let mut split = rest.splitn(2, |c: char| !c.is_ascii_alphanumeric());
    let num_tok = split.next()?;
    let act_num = parse_roman(num_tok)?;
    let title = trimmed.to_string();
    Some((act_num, title))
}

fn parse_scene_header(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.starts_with("SCENE") || trimmed.starts_with("Scene ") {
        let is_header = trimmed.len() >= 5
            && trimmed
                .as_bytes()
                .get(5)
                .is_none_or(|b| matches!(b, b' ' | b'.' | b':' | b'-') || !b.is_ascii_alphabetic());
        if is_header {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn is_non_verbal_only_bracket(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('[') && t.ends_with(']') && NonVerbalTag::parse_tag(t).is_some()
}

fn is_stage_direction_line(line: &str) -> bool {
    let t = line.trim();
    if t.len() < 3 || is_non_verbal_only_bracket(t) {
        return false;
    }
    let bracketed = t.starts_with('[') && t.ends_with(']') && t[1..t.len() - 1].find(']').is_none();
    let parenthesized =
        t.starts_with('(') && t.ends_with(')') && t[1..t.len() - 1].find(')').is_none();
    bracketed || parenthesized
}

fn strip_direction_delimiters(line: &str) -> &str {
    let t = line.trim();
    if (t.starts_with('[') && t.ends_with(']')) || (t.starts_with('(') && t.ends_with(')')) {
        t[1..t.len() - 1].trim()
    } else {
        t
    }
}

fn default_musical_params(kind: CueKind, title: &str) -> (Option<u16>, Option<String>, Option<String>) {
    let lower = title.to_ascii_lowercase();
    match kind {
        CueKind::SongSolo => {
            if lower.contains("major-general") || lower.contains("patter") {
                (
                    Some(142),
                    Some("D major".to_string()),
                    Some("brisk orchestral patter accompaniment".to_string()),
                )
            } else if lower.contains("pirate king") {
                (
                    Some(112),
                    Some("G major".to_string()),
                    Some("march-like brass and strings".to_string()),
                )
            } else {
                (
                    Some(108),
                    Some("G major".to_string()),
                    Some("light string and woodwind accompaniment".to_string()),
                )
            }
        }
        CueKind::Duet => (
            Some(96),
            Some("F major".to_string()),
            Some("lyrical duet strings and harp arpeggios".to_string()),
        ),
        CueKind::Chorus => (
            Some(118),
            Some("Bb major".to_string()),
            Some("full operetta chorus with brass cadence".to_string()),
        ),
        CueKind::Narration | CueKind::Dialogue | CueKind::StageDirection => (None, None, None),
    }
}

fn parse_number_header(line: &str) -> Option<(CueKind, String, Vec<String>)> {
    let t = line.trim();
    let upper = t.to_ascii_uppercase();

    let (kind, rest) = if let Some(r) = strip_prefix_ci(t, "SONG") {
        (CueKind::SongSolo, r)
    } else if let Some(r) = strip_prefix_ci(t, "ARIA") {
        (CueKind::SongSolo, r)
    } else if let Some(r) = strip_prefix_ci(t, "BALLAD") {
        (CueKind::SongSolo, r)
    } else if let Some(r) = strip_prefix_ci(t, "SOLO") {
        (CueKind::SongSolo, r)
    } else if let Some(r) = strip_prefix_ci(t, "RECITATIVE") {
        (CueKind::SongSolo, r)
    } else if let Some(r) = strip_prefix_ci(t, "DUET") {
        (CueKind::Duet, r)
    } else if let Some(r) = strip_prefix_ci(t, "TRIO") {
        (CueKind::Duet, r)
    } else if let Some(r) = strip_prefix_ci(t, "QUARTET") {
        (CueKind::Duet, r)
    } else if upper.starts_with("OPENING CHORUS")
        || upper.starts_with("CHORUS OF ")
        || upper == "CHORUS"
        || upper.starts_with("CHORUS —")
        || upper.starts_with("CHORUS -")
        || upper.starts_with("CHORUS.—")
        || upper.starts_with("FINALE")
    {
        return Some((
            CueKind::Chorus,
            t.trim_end_matches('.').to_string(),
            default_chorus_voices(t),
        ));
    } else {
        return None;
    };

    // Must be a header separator (`—`, `–`, `-`, `:`, `.`, or end-of-line) so words like "Songs" don't match.
    let rest_trimmed = rest.trim_start();
    let sep_ok = rest_trimmed.is_empty()
        || rest_trimmed.starts_with('—')
        || rest_trimmed.starts_with('–')
        || rest_trimmed.starts_with('-')
        || rest_trimmed.starts_with(':')
        || rest_trimmed.starts_with('.');
    if !sep_ok {
        return None;
    }

    let label = rest_trimmed
        .trim_start_matches([' ', '.', ':', '-', '—', '–'])
        .trim_end_matches('.')
        .trim();

    let voices = match kind {
        CueKind::Duet => split_partner_names(label),
        CueKind::Chorus => default_chorus_voices(t),
        CueKind::SongSolo if !label.is_empty() => vec![title_case_speaker(label)],
        _ => Vec::new(),
    };

    Some((kind, t.trim_end_matches('.').to_string(), voices))
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn split_partner_names(label: &str) -> Vec<String> {
    let normalized = label
        .replace(" AND ", "|")
        .replace(" and ", "|")
        .replace(" & ", "|")
        .replace(['&', ','], "|");
    normalized
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(title_case_speaker)
        .collect()
}

fn default_chorus_voices(header: &str) -> Vec<String> {
    let lower = header.to_ascii_lowercase();
    if let Some(idx) = lower.find("chorus of ") {
        let group = title_case_speaker(
            header[idx + "chorus of ".len()..]
                .trim_matches(|c: char| matches!(c, '.' | ':' | '—' | '-' | ' ')),
        );
        if !group.is_empty() {
            return vec![
                format!("{group} Tenor"),
                format!("{group} Baritone"),
                format!("{group} Bass"),
            ];
        }
    }
    vec![
        "Ensemble Soprano".to_string(),
        "Ensemble Tenor".to_string(),
        "Ensemble Bass".to_string(),
    ]
}

fn parse_speaker_line(line: &str) -> Option<(String, String, Vec<String>, bool)> {
    let t = line.trim();
    // Require uppercase speaker token ending in `.` or `:`.
    let sep_pos = t.find(['.', ':'])?;
    if !(2..=48).contains(&sep_pos) {
        return None;
    }
    let prefix = t[..sep_pos].trim();
    let remainder = t[sep_pos + 1..].trim();
    if prefix.is_empty() || !prefix.chars().any(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    // Reject ACT/SCENE headings.
    let upper = prefix.to_ascii_uppercase();
    if upper.starts_with("ACT ") || upper.starts_with("SCENE") {
        return None;
    }
    // Speaker prefix must be uppercase letters, spaces, hyphens, apostrophes, or '&'.
    let valid_chars = prefix
        .chars()
        .all(|c| c.is_ascii_uppercase() || matches!(c, ' ' | '-' | '\'' | '’' | '&'));
    if !valid_chars {
        return None;
    }
    let is_chorus_speaker = upper == "ALL"
        || upper == "CHORUS"
        || upper == "OMNES"
        || upper == "ENSEMBLE"
        || upper.starts_with("CHORUS OF ");
    let partners = if prefix.contains(" AND ") || prefix.contains('&') {
        split_partner_names(prefix)
    } else {
        Vec::new()
    };
    Some((prefix.to_string(), remainder.to_string(), partners, is_chorus_speaker))
}

fn infer_mood_and_pace(text: &str, kind: CueKind) -> (Mood, u8, Pace, u32) {
    let lower = text.to_ascii_lowercase();
    let exclamations = text.chars().filter(|&c| c == '!').count();
    let mood = if lower.contains("[laughter]") || lower.contains("hurrah") || lower.contains("joy") {
        Mood::Joy
    } else if lower.contains("[sigh]") || lower.contains("alas") || lower.contains("woe") {
        Mood::Sadness
    } else if lower.contains("fear") || lower.contains("danger") || lower.contains("mercy") {
        Mood::Fear
    } else if lower.contains("scorn") || lower.contains("rage") || lower.contains("villain") {
        Mood::Anger
    } else if kind == CueKind::Chorus {
        Mood::Joy
    } else {
        Mood::Neutral
    };
    let intensity = if exclamations >= 2 || mood == Mood::Joy && kind == CueKind::Chorus {
        2
    } else if exclamations == 1 || mood != Mood::Neutral {
        1
    } else {
        0
    };
    let pace = match kind {
        CueKind::StageDirection => Pace::Slow,
        CueKind::SongSolo if text.chars().count() > 90 => Pace::Fast,
        _ => Pace::Normal,
    };
    let pause_ms = match kind {
        CueKind::StageDirection => 250,
        CueKind::Chorus | CueKind::SongSolo | CueKind::Duet => 250,
        _ => 120,
    };
    (mood, intensity, pace, pause_ms)
}

fn build_pitch_contour(text: &str, kind: CueKind) -> Vec<f32> {
    if !kind.is_musical() {
        return Vec::new();
    }
    let words: Vec<&str> = text.split_whitespace().take(12).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let len = words.len() as f32;
    words
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let phase = (i as f32 + 0.5) / len;
            let arch = (phase * std::f32::consts::PI).sin();
            let punct_lift = if w.ends_with('?') {
                0.35
            } else if w.ends_with('!') {
                0.25
            } else {
                0.0
            };
            let base = match kind {
                CueKind::Chorus => 0.15,
                CueKind::Duet => 0.1,
                _ => 0.0,
            };
            ((base + arch * 0.55 + punct_lift) * 100.0).round() / 100.0
        })
        .collect()
}

fn utf16_offset_at(text: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(text.len());
    text[..clamped].encode_utf16().count()
}

struct LineSpan<'a> {
    text: &'a str,
    start: usize,
    end: usize,
}

fn split_lines_with_offsets(text: &str) -> Vec<LineSpan<'_>> {
    let mut lines = Vec::new();
    let mut offset = 0usize;
    for chunk in text.split('\n') {
        let trimmed_cr = chunk.strip_suffix('\r').unwrap_or(chunk);
        let start = offset;
        let end = start + trimmed_cr.len();
        lines.push(LineSpan {
            text: trimmed_cr,
            start,
            end,
        });
        offset += chunk.len() + 1;
    }
    lines
}

/// Parses a public-domain musical libretto (Gilbert & Sullivan / Project Gutenberg dramatic
/// format) into a structured [`MusicalScore`].
///
/// Recognizes `ACT I/II`, `SCENE`, `[Stage Directions]` / `(Stage Directions)`,
/// `SONG — ...`, `DUET — ...`, `CHORUS OF ...` / `ALL`, spoken `CHARACTER. Line...`,
/// OmniVoice inline non-verbal tags, and multi-line verse stanzas.
pub fn parse_libretto(title: impl Into<String>, text: &str) -> MusicalScore {
    let title = title.into();
    let mut cast: BTreeMap<String, CastMember> = BTreeMap::new();
    let mut acts: Vec<MusicalAct> = Vec::new();

    let mut current_scene = "1.1".to_string();
    let mut scene_counter = 0usize;
    let mut active_speaker: Option<(String, CueKind, Vec<String>)> = None;

    let ensure_act = |acts: &mut Vec<MusicalAct>, current_scene: &str| {
        if acts.is_empty() {
            acts.push(MusicalAct {
                number: 1,
                title: "ACT I".to_string(),
                scenes: vec![current_scene.to_string()],
                numbers: Vec::new(),
            });
        }
    };

    let ensure_number = |acts: &mut Vec<MusicalAct>,
                         default_kind: CueKind,
                         default_title: &str,
                         current_scene: &str| {
        ensure_act(acts, current_scene);
        let act = acts.last_mut().expect("act ensured");
        if act.numbers.is_empty() {
            let num_idx = 1usize;
            let (tempo_bpm, key_signature, _) = default_musical_params(default_kind, default_title);
            act.numbers.push(MusicalNumber {
                id: format!("{}.{num_idx}", act.number),
                title: default_title.to_string(),
                kind: default_kind,
                tempo_bpm,
                key_signature,
                cues: Vec::new(),
            });
        }
    };

    let push_number = |acts: &mut Vec<MusicalAct>,
                       kind: CueKind,
                       num_title: String,
                       current_scene: &str| {
        ensure_act(acts, current_scene);
        let act = acts.last_mut().expect("act ensured");
        // Drop an empty trailing placeholder number if none of its cues were populated.
        if act.numbers.last().is_some_and(|n| n.cues.is_empty()) {
            act.numbers.pop();
        }
        let num_idx = act.numbers.len() + 1;
        let (tempo_bpm, key_signature, _) = default_musical_params(kind, &num_title);
        act.numbers.push(MusicalNumber {
            id: format!("{}.{num_idx}", act.number),
            title: num_title,
            kind,
            tempo_bpm,
            key_signature,
            cues: Vec::new(),
        });
    };

    let push_cue = |acts: &mut Vec<MusicalAct>,
                    scene: &str,
                    speaker: String,
                    cue_text: String,
                    kind: CueKind,
                    harmony_voices: Vec<String>,
                    start: usize,
                    end: usize| {
        ensure_number(acts, kind, scene, scene);
        let act = acts.last_mut().expect("act exists");
        let num = act.numbers.last_mut().expect("number exists");
        let cue_idx = num.cues.len();
        let id = format!("{}.{cue_idx}", num.id);
        let (mood, intensity, pace, pause_ms) = infer_mood_and_pace(&cue_text, kind);
        let (def_tempo, def_key, def_acc) = if kind.is_musical() {
            default_musical_params(kind, &num.title)
        } else {
            (None, None, None)
        };
        let non_verbal_tags = NonVerbalTag::extract_from_text(&cue_text);
        let pitch_contour = build_pitch_contour(&cue_text, kind);
        let meta = MusicalCueMeta {
            kind,
            tempo_bpm: if kind.is_musical() {
                num.tempo_bpm.or(def_tempo)
            } else {
                None
            },
            key_signature: if kind.is_musical() {
                num.key_signature.clone().or(def_key)
            } else {
                None
            },
            pitch_contour,
            harmony_voices,
            accompaniment_cue: def_acc,
            non_verbal_tags,
        };
        num.cues.push(MusicalCue {
            id,
            scene: scene.to_string(),
            speaker,
            text: cue_text,
            mood,
            intensity,
            pace,
            pause_ms,
            meta,
            source_start: start,
            source_end: end,
            source_utf16_start: utf16_offset_at(text, start),
            source_utf16_end: utf16_offset_at(text, end),
        });
    };

    let lines = split_lines_with_offsets(text);
    let mut i = 0usize;
    while i < lines.len() {
        let line = &lines[i];
        let trimmed = line.text.trim();
        if trimmed.is_empty() {
            active_speaker = None;
            i += 1;
            continue;
        }

        // 1. ACT heading.
        if let Some((act_num, act_title)) = parse_act_header(trimmed) {
            scene_counter = 1;
            current_scene = format!("{act_num}.{scene_counter}");
            acts.push(MusicalAct {
                number: act_num,
                title: act_title,
                scenes: vec![current_scene.clone()],
                numbers: Vec::new(),
            });
            active_speaker = None;
            i += 1;
            continue;
        }

        // 2. SCENE heading.
        if let Some(scene_heading) = parse_scene_header(trimmed) {
            ensure_act(&mut acts, &current_scene);
            scene_counter += 1;
            let act = acts.last_mut().expect("act exists");
            current_scene = format!("{}.{scene_counter}", act.number);
            if !act.scenes.contains(&scene_heading) {
                act.scenes.push(scene_heading.clone());
            }
            push_cue(
                &mut acts,
                &current_scene,
                "narrator".to_string(),
                scene_heading,
                CueKind::StageDirection,
                Vec::new(),
                line.start,
                line.end,
            );
            active_speaker = None;
            i += 1;
            continue;
        }

        // 3. Stage direction line (`[...]` or `(...)`).
        if is_stage_direction_line(trimmed) {
            let dir_text = strip_direction_delimiters(trimmed).to_string();
            push_cue(
                &mut acts,
                &current_scene,
                "narrator".to_string(),
                dir_text,
                CueKind::StageDirection,
                Vec::new(),
                line.start,
                line.end,
            );
            active_speaker = None;
            i += 1;
            continue;
        }

        // 4. Musical number header (`SONG — ...`, `DUET — ...`, `CHORUS OF ...`).
        if let Some((num_kind, num_title, voices)) = parse_number_header(trimmed) {
            // If a `CHORUS OF ...` line carries inline lyrics after `.` or `:`, split them out
            // so the heading starts a Chorus number AND the inline lyrics become its first cue.
            let inline_split = if num_kind == CueKind::Chorus {
                trimmed.find(['.', ':']).and_then(|pos| {
                    let after = trimmed[pos + 1..].trim();
                    if !after.is_empty() && !after.starts_with('—') && !after.starts_with('-') {
                        Some((trimmed[..pos].trim().to_string(), after.to_string(), pos + 1))
                    } else {
                        None
                    }
                })
            } else {
                None
            };

            let header_title = inline_split
                .as_ref()
                .map(|(h, _, _)| h.clone())
                .unwrap_or(num_title);
            let header_voices = if inline_split.is_some() {
                default_chorus_voices(&header_title)
            } else {
                voices
            };

            push_number(&mut acts, num_kind, header_title.clone(), &current_scene);
            if num_kind == CueKind::Chorus {
                let chorus_name =
                    if let Some(idx) = header_title.to_ascii_uppercase().find("CHORUS OF ") {
                        &header_title[idx + "CHORUS OF ".len()..]
                    } else {
                        "Chorus"
                    };
                let chorus_id = ensure_cast_member(&mut cast, chorus_name);
                if let Some((_, inline_lyrics, offset_rel)) = inline_split {
                    let mut block_text = inline_lyrics;
                    let block_start = line.start + offset_rel;
                    let mut block_end = line.end;
                    while i + 1 < lines.len() {
                        let next_trimmed = lines[i + 1].text.trim();
                        if next_trimmed.is_empty()
                            || parse_act_header(next_trimmed).is_some()
                            || parse_scene_header(next_trimmed).is_some()
                            || is_stage_direction_line(next_trimmed)
                            || parse_number_header(next_trimmed).is_some()
                            || parse_speaker_line(next_trimmed).is_some()
                        {
                            break;
                        }
                        i += 1;
                        block_text.push(' ');
                        block_text.push_str(next_trimmed);
                        block_end = lines[i].end;
                    }
                    push_cue(
                        &mut acts,
                        &current_scene,
                        chorus_id.clone(),
                        block_text,
                        CueKind::Chorus,
                        header_voices.clone(),
                        block_start,
                        block_end,
                    );
                }
                active_speaker = Some((chorus_id, CueKind::Chorus, header_voices));
            } else if num_kind == CueKind::Duet {
                for v in &header_voices {
                    let _ = ensure_cast_member(&mut cast, v);
                }
                if let Some(first) = header_voices.first() {
                    active_speaker = Some((first.clone(), CueKind::Duet, header_voices));
                } else {
                    active_speaker = None;
                }
            } else if let Some(first) = header_voices.first() {
                let speaker_id = ensure_cast_member(&mut cast, first);
                active_speaker = Some((speaker_id, CueKind::SongSolo, Vec::new()));
            } else {
                active_speaker = None;
            }
            i += 1;
            continue;
        }

        // 5. Speaker cue (`CHARACTER. Line...` or `MABEL AND FREDERIC. Line...`).
        if let Some((raw_speaker, first_line, partners, is_chorus_speaker)) =
            parse_speaker_line(trimmed)
        {
            ensure_act(&mut acts, &current_scene);
            let current_num_kind = acts
                .last()
                .and_then(|a| a.numbers.last())
                .map(|n| n.kind)
                .unwrap_or(CueKind::Dialogue);

            let (speaker_id, cue_kind, harmony_voices) = if is_chorus_speaker {
                let label = if let Some(idx) = raw_speaker.to_ascii_uppercase().find("CHORUS OF ") {
                    &raw_speaker[idx + "CHORUS OF ".len()..]
                } else if raw_speaker.eq_ignore_ascii_case("ALL") {
                    "All"
                } else {
                    "Chorus"
                };
                let id = ensure_cast_member(&mut cast, label);
                let voices = default_chorus_voices(&raw_speaker);
                (id, CueKind::Chorus, voices)
            } else if partners.len() >= 2 {
                for p in &partners {
                    let _ = ensure_cast_member(&mut cast, p);
                }
                let primary = ensure_cast_member(&mut cast, &partners[0]);
                (primary, CueKind::Duet, partners)
            } else {
                let id = ensure_cast_member(&mut cast, &raw_speaker);
                let kind = if current_num_kind.is_musical() {
                    current_num_kind
                } else {
                    CueKind::Dialogue
                };
                let voices = if kind == CueKind::Duet {
                    // Inherit partner list from active duet number if available.
                    if let Some((_, CueKind::Duet, ref active_v)) = active_speaker {
                        active_v.clone()
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };
                (id, kind, voices)
            };

            let mut block_text = first_line;
            let block_start = line.start;
            let mut block_end = line.end;

            // Collect contiguous stanza/continuation lines belonging to this speaker.
            while i + 1 < lines.len() {
                let next_trimmed = lines[i + 1].text.trim();
                if next_trimmed.is_empty()
                    || parse_act_header(next_trimmed).is_some()
                    || parse_scene_header(next_trimmed).is_some()
                    || is_stage_direction_line(next_trimmed)
                    || parse_number_header(next_trimmed).is_some()
                    || parse_speaker_line(next_trimmed).is_some()
                {
                    break;
                }
                i += 1;
                if !block_text.is_empty() {
                    block_text.push(' ');
                }
                block_text.push_str(next_trimmed);
                block_end = lines[i].end;
            }

            if !block_text.is_empty() {
                push_cue(
                    &mut acts,
                    &current_scene,
                    speaker_id.clone(),
                    block_text,
                    cue_kind,
                    harmony_voices.clone(),
                    block_start,
                    block_end,
                );
            }
            active_speaker = Some((speaker_id, cue_kind, harmony_voices));
            i += 1;
            continue;
        }

        // 6. Verse stanza continuation inside an active musical number or plain narration.
        let (speaker, kind, harmony_voices) = if let Some((ref sp, k, ref hv)) = active_speaker {
            (sp.clone(), k, hv.clone())
        } else {
            ("narrator".to_string(), CueKind::Narration, Vec::new())
        };

        let mut block_text = trimmed.to_string();
        let block_start = line.start;
        let mut block_end = line.end;
        while i + 1 < lines.len() {
            let next_trimmed = lines[i + 1].text.trim();
            if next_trimmed.is_empty()
                || parse_act_header(next_trimmed).is_some()
                || parse_scene_header(next_trimmed).is_some()
                || is_stage_direction_line(next_trimmed)
                || parse_number_header(next_trimmed).is_some()
                || parse_speaker_line(next_trimmed).is_some()
            {
                break;
            }
            i += 1;
            block_text.push(' ');
            block_text.push_str(next_trimmed);
            block_end = lines[i].end;
        }

        push_cue(
            &mut acts,
            &current_scene,
            speaker,
            block_text,
            kind,
            harmony_voices,
            block_start,
            block_end,
        );
        i += 1;
    }

    MusicalScore { title, cast, acts }
}
