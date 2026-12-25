//! WASM-safe interactive studio editing session with validated pronunciations,
//! A/B take history, lossless undo/redo command stack, and deterministic scene patching.

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use crate::dto::{
    ALLOWED_INTENSITIES, ALLOWED_PAUSES_MS, CastMember, ChunkStatus, ChunkSummary, CueNode,
    CueSpec, DirectionConfig, EditCommand, RevisionRequest, StudioPhase, StudioSnapshot,
    TakeVersion,
};

/// Errors returned by studio editing, validation, direction, and synthesis APIs.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StudioError {
    #[error("unknown chunk '{0}'")]
    UnknownChunk(String),

    #[error("invalid take index {index} for chunk '{chunk_id}' (available takes: {count})")]
    InvalidTakeIndex {
        chunk_id: String,
        index: usize,
        count: usize,
    },

    #[error("invalid pronunciation rule: '{term}' -> '{reading}'")]
    InvalidPronunciation { term: String, reading: String },

    #[error("invalid speaker '{0}'")]
    InvalidSpeaker(String),

    #[error("invalid cue control: {0}")]
    InvalidControl(String),

    #[error("ambiguous cast alias '{0}'")]
    AmbiguousAlias(String),

    #[error("invalid cast character: {0}")]
    InvalidCharacter(String),

    #[error("duplicate chunk id '{0}'")]
    DuplicateChunkId(String),

    #[error(
        "offset ordering violation in chapter {chapter_index} at chunk '{chunk_id}' \
         (previous end {prev_end}, start {start})"
    )]
    InvalidOffsetOrder {
        chapter_index: usize,
        chunk_id: String,
        prev_end: usize,
        start: usize,
    },

    #[error("scene mismatch for chunk '{chunk_id}': expected '{scene_id}', found '{actual_scene}'")]
    SceneMismatch {
        scene_id: String,
        chunk_id: String,
        actual_scene: String,
    },

    #[error("invariant violation: {0}")]
    InvariantViolation(String),

    #[error("direction backend error: {0}")]
    Direction(String),

    #[error("synthesis error: {0}")]
    Synthesis(String),

    #[error("serialization error: {0}")]
    Serialization(String),

    #[error("io error: {0}")]
    Io(String),
}

/// Normalizes a character name or alias identically to `director.py::name_key`.
pub fn name_key(label: &str) -> String {
    let replaced = label.replace('’', "'");
    replaced
        .split_whitespace()
        .map(|part| part.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Builds a normalized `alias -> canonical_id` index, rejecting ambiguous aliases.
pub fn cast_index(cast: &BTreeMap<String, CastMember>) -> Result<BTreeMap<String, String>, StudioError> {
    let mut index = BTreeMap::new();
    for (key, member) in cast {
        for label in std::iter::once(key.as_str()).chain(member.aliases.iter().map(String::as_str)) {
            let token = name_key(label);
            if token.is_empty() {
                return Err(StudioError::InvalidCharacter(format!(
                    "empty name or alias for '{key}'"
                )));
            }
            if let Some(existing) = index.get(&token) {
                if existing != key {
                    return Err(StudioError::AmbiguousAlias(label.to_string()));
                }
            } else {
                index.insert(token, key.clone());
            }
        }
    }
    Ok(index)
}

fn is_pronunciation_separator(ch: char) -> bool {
    matches!(ch, ' ' | '’' | '\'' | '‐' | '-')
}

fn is_regex_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Validates a pronunciation key or reading against `director.py::spoken_text`:
/// `1..=64` Unicode chars matching `[^\W\d_]+(?:[ ’'‐-][^\W\d_]+)*`.
pub fn validate_pronunciation_token(token: &str) -> bool {
    let char_count = token.chars().count();
    if char_count == 0 || char_count > 64 {
        return false;
    }
    let mut expect_letter = true;
    for ch in token.chars() {
        if ch.is_alphabetic() {
            expect_letter = false;
        } else if !expect_letter && is_pronunciation_separator(ch) {
            expect_letter = true;
        } else {
            return false;
        }
    }
    !expect_letter
}

/// Applies reviewed, case-sensitive, exact word-bounded pronunciation overrides to `text`.
///
/// Mirrors `director.py::spoken_text` without requiring the `regex` crate (keeping WASM lean).
/// Never modifies source offsets — call only to produce spoken text for synthesis.
pub fn apply_pronunciations(
    text: &str,
    pronunciations: &BTreeMap<String, String>,
) -> Result<String, StudioError> {
    if pronunciations.is_empty() {
        return Ok(text.to_string());
    }
    for (term, reading) in pronunciations {
        if !validate_pronunciation_token(term) || !validate_pronunciation_token(reading) {
            return Err(StudioError::InvalidPronunciation {
                term: term.clone(),
                reading: reading.clone(),
            });
        }
    }
    let mut rules: Vec<(&str, &str)> = pronunciations
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    // Longest match first, matching `sorted(self.pronunciations, key=len, reverse=True)`.
    rules.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()).then_with(|| a.0.cmp(b.0)));

    let mut out = String::with_capacity(text.len());
    let mut pos = 0usize;
    while pos < text.len() {
        let prev_is_word = text[..pos]
            .chars()
            .next_back()
            .is_some_and(is_regex_word_char);
        let mut matched = false;
        if !prev_is_word {
            let tail = &text[pos..];
            for &(term, reading) in &rules {
                if let Some(after) = tail.strip_prefix(term) {
                    let next_is_word = after.chars().next().is_some_and(is_regex_word_char);
                    if !next_is_word {
                        out.push_str(reading);
                        pos += term.len();
                        matched = true;
                        break;
                    }
                }
            }
        }
        if !matched {
            let ch = text[pos..].chars().next().expect("pos < text.len()");
            out.push(ch);
            pos += ch.len_utf8();
        }
    }
    Ok(out)
}

fn validate_cue_controls(cue: &CueSpec) -> Result<(), StudioError> {
    if !ALLOWED_INTENSITIES.contains(&cue.intensity) {
        return Err(StudioError::InvalidControl(format!(
            "intensity {} not in {:?}",
            cue.intensity, ALLOWED_INTENSITIES
        )));
    }
    if !ALLOWED_PAUSES_MS.contains(&cue.pause_ms) {
        return Err(StudioError::InvalidControl(format!(
            "pause_ms {} not in {:?}",
            cue.pause_ms, ALLOWED_PAUSES_MS
        )));
    }
    Ok(())
}

fn validate_cast_member(member: &CastMember) -> Result<(), StudioError> {
    let key = name_key(&member.id);
    if key.is_empty() || member.id.chars().count() > 64 || key == "narrator" {
        return Err(StudioError::InvalidCharacter(member.id.clone()));
    }
    if member.aliases.len() > 12 {
        return Err(StudioError::InvalidCharacter(format!(
            "'{}' has too many aliases ({})",
            member.id,
            member.aliases.len()
        )));
    }
    for alias in &member.aliases {
        let token = name_key(alias);
        if token.is_empty() || alias.chars().count() > 64 || token == "narrator" {
            return Err(StudioError::InvalidCharacter(alias.clone()));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
enum UndoPayload {
    Cue {
        chunk_id: String,
        prev_cue: CueSpec,
        prev_override: bool,
    },
    ActiveTake {
        chunk_id: String,
        prev_index: usize,
    },
    Cast {
        id: String,
        prev_member: Option<CastMember>,
    },
    Pronunciation {
        term: String,
        prev_reading: Option<String>,
    },
    ScenePatch {
        entries: Vec<(String, CueSpec, bool)>,
    },
}

#[derive(Debug, Clone)]
struct UndoEntry {
    command: EditCommand,
    inverse: UndoPayload,
}

/// WASM-safe interactive studio editor holding script cues, cast, pronunciation rules,
/// A/B take histories, and a full undo/redo command stack.
#[derive(Debug, Clone)]
pub struct StudioSession {
    pub job_id: String,
    pub book_title: String,
    pub phase: StudioPhase,
    pub config: DirectionConfig,
    pub continuity: String,
    pub cues: Vec<CueNode>,
    pub cast: BTreeMap<String, CastMember>,
    pub pronunciations: BTreeMap<String, String>,
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
}

impl StudioSession {
    /// Creates an empty session for `book_title` with `config`.
    pub fn new(book_title: impl Into<String>, config: DirectionConfig) -> Self {
        Self {
            job_id: "local-session".to_string(),
            book_title: book_title.into(),
            phase: StudioPhase::Direction,
            config,
            continuity: String::new(),
            cues: Vec::new(),
            cast: BTreeMap::new(),
            pronunciations: BTreeMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// Creates a session pre-populated with ordered [`CueNode`] records.
    pub fn with_cues(
        book_title: impl Into<String>,
        config: DirectionConfig,
        cues: Vec<CueNode>,
    ) -> Result<Self, StudioError> {
        let mut session = Self::new(book_title, config);
        session.cues = cues;
        session.validate_invariants()?;
        Ok(session)
    }

    /// Exports a serializable snapshot suitable for HTTP/IPC/localStorage persistence.
    pub fn snapshot(&self) -> StudioSnapshot {
        StudioSnapshot {
            job_id: self.job_id.clone(),
            book_title: self.book_title.clone(),
            phase: self.phase,
            config: self.config.clone(),
            continuity: self.continuity.clone(),
            cast: self.cast.clone(),
            pronunciations: self.pronunciations.clone(),
            cues: self.cues.clone(),
            undo_depth: self.undo_stack.len(),
            redo_depth: self.redo_stack.len(),
        }
    }

    /// Restores and validates a session from a [`StudioSnapshot`].
    pub fn from_snapshot(snapshot: StudioSnapshot) -> Result<Self, StudioError> {
        let session = Self {
            job_id: snapshot.job_id,
            book_title: snapshot.book_title,
            phase: snapshot.phase,
            config: snapshot.config,
            continuity: snapshot.continuity,
            cues: snapshot.cues,
            cast: snapshot.cast,
            pronunciations: snapshot.pronunciations,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        };
        session.validate_invariants()?;
        Ok(session)
    }

    /// Serializes the current session snapshot to JSON (WASM-safe helper for storage/IPC).
    pub fn to_snapshot_json(&self) -> Result<String, StudioError> {
        serde_json::to_string(&self.snapshot())
            .map_err(|e| StudioError::Serialization(e.to_string()))
    }

    /// Restores and validates a session from a JSON-encoded [`StudioSnapshot`].
    pub fn from_snapshot_json(json: &str) -> Result<Self, StudioError> {
        let snapshot: StudioSnapshot =
            serde_json::from_str(json).map_err(|e| StudioError::Serialization(e.to_string()))?;
        Self::from_snapshot(snapshot)
    }

    pub fn cue(&self, chunk_id: &str) -> Option<&CueNode> {
        self.cues.iter().find(|c| c.chunk_id == chunk_id)
    }

    pub fn cue_mut(&mut self, chunk_id: &str) -> Option<&mut CueNode> {
        self.cues.iter_mut().find(|c| c.chunk_id == chunk_id)
    }

    /// Applies pronunciation rules to `text` without altering source offsets.
    pub fn spoken_text(&self, text: &str) -> Result<String, StudioError> {
        apply_pronunciations(text, &self.pronunciations)
    }

    /// Returns the synthesis-ready spoken text for `chunk_id` (override + pronunciations).
    pub fn spoken_text_for_chunk(&self, chunk_id: &str) -> Result<String, StudioError> {
        let node = self
            .cue(chunk_id)
            .ok_or_else(|| StudioError::UnknownChunk(chunk_id.to_string()))?;
        self.spoken_text(node.effective_text())
    }

    /// Resolves the TTS voice preset ID for `speaker`.
    pub fn resolve_voice(&self, speaker: &str) -> String {
        if speaker == "narrator" {
            return self.config.default_voice.clone();
        }
        self.cast
            .get(speaker)
            .and_then(|m| m.voice_id.clone())
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| self.config.default_voice.clone())
    }

    /// Builds a compact [`ChunkSummary`] for `chunk_id`.
    pub fn chunk_summary(&self, chunk_id: &str) -> Option<ChunkSummary> {
        let node = self.cue(chunk_id)?;
        Some(self.summarize_node(node))
    }

    /// Builds compact [`ChunkSummary`] records for every chunk in order.
    pub fn chunk_summaries(&self) -> Vec<ChunkSummary> {
        self.cues.iter().map(|n| self.summarize_node(n)).collect()
    }

    fn summarize_node(&self, node: &CueNode) -> ChunkSummary {
        let spoken_text = self
            .spoken_text(node.effective_text())
            .unwrap_or_else(|_| node.effective_text().to_string());
        let wav_path = node.active_take_version().map(|t| t.audio_ref.clone());
        ChunkSummary {
            id: node.chunk_id.clone(),
            chapter_index: node.chapter_index,
            chapter_title: node.chapter_title.clone(),
            scene: node.scene.clone(),
            index: node.index,
            text: node.text.clone(),
            spoken_text,
            cue: node.cue.clone(),
            status: node.status,
            reason: node.reason.clone(),
            active_take_index: node.active_take,
            take_count: node.takes.len(),
            wav_path,
            source_start: node.source_start,
            source_end: node.source_end,
            source_utf16_start: node.source_utf16_start,
            source_utf16_end: node.source_utf16_end,
        }
    }

    /// Appends a new synthesized take version to `chunk_id` and activates it.
    pub fn record_take(&mut self, chunk_id: &str, take: TakeVersion) -> Result<usize, StudioError> {
        let node = self
            .cue_mut(chunk_id)
            .ok_or_else(|| StudioError::UnknownChunk(chunk_id.to_string()))?;
        node.takes.push(take);
        let idx = node.takes.len() - 1;
        node.active_take = idx;
        if node.status == ChunkStatus::Pending
            || node.status == ChunkStatus::Synthesizing
            || node.status == ChunkStatus::Revising
        {
            node.status = if node.takes[idx].is_verified {
                ChunkStatus::Verified
            } else {
                ChunkStatus::Unchecked
            };
        }
        Ok(idx)
    }

    /// Selects an existing take version on `chunk_id` for A/B comparison (undoable).
    pub fn select_take(&mut self, chunk_id: &str, idx: usize) -> Result<&TakeVersion, StudioError> {
        self.apply_edit(EditCommand::SelectTake {
            chunk_id: chunk_id.to_string(),
            take_index: idx,
        })?;
        self.active_take(chunk_id)
            .ok_or_else(|| StudioError::UnknownChunk(chunk_id.to_string()))
    }

    /// Returns all recorded takes for `chunk_id`.
    pub fn takes(&self, chunk_id: &str) -> Option<&[TakeVersion]> {
        self.cue(chunk_id).map(|n| n.takes.as_slice())
    }

    /// Returns the currently selected take for `chunk_id`.
    pub fn active_take(&self, chunk_id: &str) -> Option<&TakeVersion> {
        self.cue(chunk_id).and_then(CueNode::active_take_version)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_depth(&self) -> usize {
        self.redo_stack.len()
    }

    /// Validates and applies an interactive [`EditCommand`], pushing its inverse onto the undo stack.
    pub fn apply_edit(&mut self, cmd: EditCommand) -> Result<(), StudioError> {
        let inverse = self.execute_command(&cmd)?;
        self.undo_stack.push(UndoEntry {
            command: cmd,
            inverse,
        });
        self.redo_stack.clear();
        Ok(())
    }

    /// Reverts the most recent edit, returning the undone command.
    pub fn undo(&mut self) -> Option<EditCommand> {
        let entry = self.undo_stack.pop()?;
        self.apply_inverse(entry.inverse.clone());
        let cmd = entry.command.clone();
        self.redo_stack.push(entry);
        Some(cmd)
    }

    /// Re-applies the most recently undone edit, returning the re-applied command.
    pub fn redo(&mut self) -> Option<EditCommand> {
        let entry = self.redo_stack.pop()?;
        // Redo re-executes a previously validated command and keeps its inverse.
        if let Ok(inverse) = self.execute_command(&entry.command) {
            self.undo_stack.push(UndoEntry {
                command: entry.command.clone(),
                inverse,
            });
            Some(entry.command)
        } else {
            None
        }
    }

    /// Applies a single-scene re-direction patch without disturbing other scenes or user overrides.
    ///
    /// Returns the number of cues updated. Recorded on the undo/redo stack as one atomic command.
    pub fn apply_scene_patch(
        &mut self,
        scene_id: &str,
        updated_cues: Vec<CueSpec>,
    ) -> Result<usize, StudioError> {
        let count_before = self.undo_stack.len();
        self.apply_edit(EditCommand::ApplyScenePatch {
            scene_id: scene_id.to_string(),
            cues: updated_cues,
        })?;
        let updated = match self.undo_stack.get(count_before).map(|e| &e.inverse) {
            Some(UndoPayload::ScenePatch { entries }) => entries.len(),
            _ => 0,
        };
        Ok(updated)
    }

    /// Applies a live [`RevisionRequest`]'s cue changes to `req.chunk_id`, marking it as a user override.
    pub fn apply_revision_cue(&mut self, req: &RevisionRequest) -> Result<CueSpec, StudioError> {
        let mut next_cue = self
            .cue(&req.chunk_id)
            .ok_or_else(|| StudioError::UnknownChunk(req.chunk_id.clone()))?
            .cue
            .clone();
        if let Some(ref speaker) = req.speaker {
            next_cue.speaker = speaker.clone();
        }
        if let Some(mood) = req.mood {
            next_cue.mood = mood;
        }
        if let Some(intensity) = req.intensity {
            next_cue.intensity = intensity;
        }
        if let Some(pace) = req.pace {
            next_cue.pace = pace;
        }
        if let Some(pause_ms) = req.pause_ms {
            next_cue.pause_ms = pause_ms;
        }
        if req.clear_text_override {
            next_cue.text_override = None;
        } else if let Some(ref text_override) = req.text_override {
            next_cue.text_override = Some(text_override.clone());
        }
        next_cue.uncertain = false;

        self.apply_edit(EditCommand::UpdateCue {
            chunk_id: req.chunk_id.clone(),
            cue: next_cue.clone(),
        })?;
        Ok(next_cue)
    }

    fn check_speaker_known(&self, speaker: &str) -> Result<(), StudioError> {
        if speaker == "narrator" || self.cast.contains_key(speaker) {
            Ok(())
        } else {
            Err(StudioError::InvalidSpeaker(speaker.to_string()))
        }
    }

    fn execute_command(&mut self, cmd: &EditCommand) -> Result<UndoPayload, StudioError> {
        match cmd {
            EditCommand::UpdateCue { chunk_id, cue } => {
                validate_cue_controls(cue)?;
                self.check_speaker_known(&cue.speaker)?;
                let node = self
                    .cue_mut(chunk_id)
                    .ok_or_else(|| StudioError::UnknownChunk(chunk_id.clone()))?;
                let prev_cue = node.cue.clone();
                let prev_override = node.user_override;
                node.cue = cue.clone();
                node.user_override = true;
                Ok(UndoPayload::Cue {
                    chunk_id: chunk_id.clone(),
                    prev_cue,
                    prev_override,
                })
            }
            EditCommand::SelectTake {
                chunk_id,
                take_index,
            } => {
                let node = self
                    .cue_mut(chunk_id)
                    .ok_or_else(|| StudioError::UnknownChunk(chunk_id.clone()))?;
                let count = node.takes.len();
                if *take_index >= count {
                    return Err(StudioError::InvalidTakeIndex {
                        chunk_id: chunk_id.clone(),
                        index: *take_index,
                        count,
                    });
                }
                let prev_index = node.active_take;
                node.active_take = *take_index;
                Ok(UndoPayload::ActiveTake {
                    chunk_id: chunk_id.clone(),
                    prev_index,
                })
            }
            EditCommand::UpsertCast { member } => {
                validate_cast_member(member)?;
                let mut candidate = self.cast.clone();
                let prev_member = candidate.insert(member.id.clone(), member.clone());
                cast_index(&candidate)?;
                self.cast = candidate;
                Ok(UndoPayload::Cast {
                    id: member.id.clone(),
                    prev_member,
                })
            }
            EditCommand::RemoveCast { id } => {
                if let Some(cue) = self.cues.iter().find(|c| c.cue.speaker == *id) {
                    return Err(StudioError::InvariantViolation(format!(
                        "cannot remove speaker '{id}' still referenced by chunk '{}'",
                        cue.chunk_id
                    )));
                }
                let prev_member = self.cast.remove(id);
                Ok(UndoPayload::Cast {
                    id: id.clone(),
                    prev_member,
                })
            }
            EditCommand::SetPronunciation { term, reading } => {
                if !validate_pronunciation_token(term) || !validate_pronunciation_token(reading) {
                    return Err(StudioError::InvalidPronunciation {
                        term: term.clone(),
                        reading: reading.clone(),
                    });
                }
                let prev_reading = self.pronunciations.insert(term.clone(), reading.clone());
                Ok(UndoPayload::Pronunciation {
                    term: term.clone(),
                    prev_reading,
                })
            }
            EditCommand::RemovePronunciation { term } => {
                let prev_reading = self.pronunciations.remove(term);
                Ok(UndoPayload::Pronunciation {
                    term: term.clone(),
                    prev_reading,
                })
            }
            EditCommand::ApplyScenePatch { scene_id, cues } => {
                // Validate every cue up-front so patching is strictly atomic.
                for cue in cues {
                    validate_cue_controls(cue)?;
                    self.check_speaker_known(&cue.speaker)?;
                    let node = self
                        .cue(&cue.id)
                        .ok_or_else(|| StudioError::UnknownChunk(cue.id.clone()))?;
                    if node.scene != *scene_id {
                        return Err(StudioError::SceneMismatch {
                            scene_id: scene_id.clone(),
                            chunk_id: cue.id.clone(),
                            actual_scene: node.scene.clone(),
                        });
                    }
                }
                let mut entries = Vec::new();
                for cue in cues {
                    let node = self.cue_mut(&cue.id).expect("validated chunk exists");
                    // Preserve manual user overrides inside the patched scene.
                    if node.user_override {
                        continue;
                    }
                    entries.push((node.chunk_id.clone(), node.cue.clone(), node.user_override));
                    let preserved_override_text = node.cue.text_override.clone();
                    node.cue = cue.clone();
                    if node.cue.text_override.is_none() {
                        node.cue.text_override = preserved_override_text;
                    }
                }
                Ok(UndoPayload::ScenePatch { entries })
            }
        }
    }

    fn apply_inverse(&mut self, inverse: UndoPayload) {
        match inverse {
            UndoPayload::Cue {
                chunk_id,
                prev_cue,
                prev_override,
            } => {
                if let Some(node) = self.cue_mut(&chunk_id) {
                    node.cue = prev_cue;
                    node.user_override = prev_override;
                }
            }
            UndoPayload::ActiveTake {
                chunk_id,
                prev_index,
            } => {
                if let Some(node) = self.cue_mut(&chunk_id)
                    && prev_index < node.takes.len()
                {
                    node.active_take = prev_index;
                }
            }
            UndoPayload::Cast { id, prev_member } => {
                if let Some(member) = prev_member {
                    self.cast.insert(id, member);
                } else {
                    self.cast.remove(&id);
                }
            }
            UndoPayload::Pronunciation { term, prev_reading } => {
                if let Some(reading) = prev_reading {
                    self.pronunciations.insert(term, reading);
                } else {
                    self.pronunciations.remove(&term);
                }
            }
            UndoPayload::ScenePatch { entries } => {
                for (chunk_id, prev_cue, prev_override) in entries {
                    if let Some(node) = self.cue_mut(&chunk_id) {
                        node.cue = prev_cue;
                        node.user_override = prev_override;
                    }
                }
            }
        }
    }

    /// Validates all structural invariants of the session:
    /// - unique chunk IDs
    /// - valid cast keys/aliases with no collisions or `"narrator"` entries
    /// - every cue speaker exists in `cast` or is `"narrator"`
    /// - cue controls (`intensity`, `pause_ms`) are in allowed sets
    /// - UTF-8 and UTF-16 offsets are strictly ordered and non-overlapping per chapter
    /// - `active_take` is in bounds when takes exist
    /// - every pronunciation rule is safe and bounded
    pub fn validate_invariants(&self) -> Result<(), StudioError> {
        for member in self.cast.values() {
            validate_cast_member(member)?;
        }
        cast_index(&self.cast)?;

        for (term, reading) in &self.pronunciations {
            if !validate_pronunciation_token(term) || !validate_pronunciation_token(reading) {
                return Err(StudioError::InvalidPronunciation {
                    term: term.clone(),
                    reading: reading.clone(),
                });
            }
        }

        let mut seen_ids = BTreeSet::new();
        let mut prev_end_by_chapter: BTreeMap<usize, (usize, usize)> = BTreeMap::new();

        for node in &self.cues {
            if !seen_ids.insert(node.chunk_id.as_str()) {
                return Err(StudioError::DuplicateChunkId(node.chunk_id.clone()));
            }
            self.check_speaker_known(&node.cue.speaker)?;
            validate_cue_controls(&node.cue)?;

            if node.source_start > node.source_end {
                return Err(StudioError::InvalidOffsetOrder {
                    chapter_index: node.chapter_index,
                    chunk_id: node.chunk_id.clone(),
                    prev_end: node.source_end,
                    start: node.source_start,
                });
            }
            if node.source_utf16_start > node.source_utf16_end {
                return Err(StudioError::InvalidOffsetOrder {
                    chapter_index: node.chapter_index,
                    chunk_id: node.chunk_id.clone(),
                    prev_end: node.source_utf16_end,
                    start: node.source_utf16_start,
                });
            }
            if let Some(&(prev_utf8, prev_utf16)) = prev_end_by_chapter.get(&node.chapter_index) {
                if node.source_start < prev_utf8 {
                    return Err(StudioError::InvalidOffsetOrder {
                        chapter_index: node.chapter_index,
                        chunk_id: node.chunk_id.clone(),
                        prev_end: prev_utf8,
                        start: node.source_start,
                    });
                }
                if node.source_utf16_start < prev_utf16 {
                    return Err(StudioError::InvalidOffsetOrder {
                        chapter_index: node.chapter_index,
                        chunk_id: node.chunk_id.clone(),
                        prev_end: prev_utf16,
                        start: node.source_utf16_start,
                    });
                }
            }
            prev_end_by_chapter.insert(node.chapter_index, (node.source_end, node.source_utf16_end));

            if !node.takes.is_empty() && node.active_take >= node.takes.len() {
                return Err(StudioError::InvalidTakeIndex {
                    chunk_id: node.chunk_id.clone(),
                    index: node.active_take,
                    count: node.takes.len(),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::dto::{Baseline, Mood, Pace};

    fn sample_cue_node(id: &str, scene: &str, index: usize, start: usize, end: usize) -> CueNode {
        CueNode {
            chunk_id: id.to_string(),
            chapter_index: 0,
            chapter_title: "Chapter 1".to_string(),
            scene: scene.to_string(),
            index,
            is_dialogue: false,
            turn: String::new(),
            text: "Hello Will, will you meet Soren?".to_string(),
            source_start: start,
            source_end: end,
            source_utf16_start: start,
            source_utf16_end: end,
            cue: CueSpec::neutral(id, scene),
            status: ChunkStatus::Pending,
            reason: String::new(),
            takes: Vec::new(),
            active_take: 0,
            user_override: false,
        }
    }

    fn make_take(num: u32, cue: CueSpec, reason: &str) -> TakeVersion {
        TakeVersion {
            take_number: num,
            created_at: Utc::now(),
            audio_ref: format!("mem://{}/take-{num}.wav", cue.id),
            duration_ms: 1200 + num as u64 * 100,
            sample_rate: 24_000,
            seed: Some(num as u64),
            cue,
            spoken_text: "spoken".to_string(),
            reason: reason.to_string(),
            is_verified: true,
        }
    }

    #[test]
    fn pronunciation_rules_are_case_sensitive_word_bounded_and_validated() {
        let mut rules = BTreeMap::new();
        rules.insert("Will".to_string(), "Wyll".to_string());
        rules.insert("Soren".to_string(), "Soh-ren".to_string());
        rules.insert("Soren Vance".to_string(), "Soh-ren Vahns".to_string());

        let out = apply_pronunciations("Will will meet Soren Vance and Soren.", &rules).unwrap();
        assert_eq!(out, "Wyll will meet Soh-ren Vahns and Soh-ren.");

        // Partial word must not match.
        let partial = apply_pronunciations("Willingness and Sorenson.", &rules).unwrap();
        assert_eq!(partial, "Willingness and Sorenson.");

        // Invalid token rejected.
        assert!(!validate_pronunciation_token("bad123"));
        assert!(!validate_pronunciation_token(""));
        assert!(!validate_pronunciation_token("double  space"));
        assert!(validate_pronunciation_token("O’Brien"));
        assert!(validate_pronunciation_token("Jean-Luc"));
    }

    #[test]
    fn ab_take_switching_and_undo_redo_work_losslessly() {
        let cues = vec![
            sample_cue_node("1.1.0", "1.1", 0, 0, 32),
            sample_cue_node("1.2.0", "1.2", 1, 35, 67),
        ];
        let mut session = StudioSession::with_cues("Test Book", DirectionConfig::default(), cues).unwrap();

        // Add cast member and update cue mood.
        let elena = CastMember::new("Elena", Baseline::Bright);
        session.apply_edit(EditCommand::UpsertCast { member: elena }).unwrap();

        let mut excited = CueSpec::neutral("1.1.0", "1.1");
        excited.speaker = "Elena".to_string();
        excited.mood = Mood::Joy;
        excited.intensity = 2;
        excited.pace = Pace::Fast;
        excited.pause_ms = 250;
        session
            .apply_edit(EditCommand::UpdateCue {
                chunk_id: "1.1.0".to_string(),
                cue: excited.clone(),
            })
            .unwrap();

        // Record two takes for A/B comparison.
        let take1 = make_take(1, CueSpec::neutral("1.1.0", "1.1"), "initial");
        let take2 = make_take(2, excited.clone(), "revision");
        session.record_take("1.1.0", take1).unwrap();
        session.record_take("1.1.0", take2).unwrap();
        assert_eq!(session.active_take("1.1.0").unwrap().take_number, 2);

        // Switch back to take A (index 0) and undo/redo the switch.
        session.select_take("1.1.0", 0).unwrap();
        assert_eq!(session.active_take("1.1.0").unwrap().take_number, 1);

        session.undo().unwrap();
        assert_eq!(session.active_take("1.1.0").unwrap().take_number, 2);

        session.redo().unwrap();
        assert_eq!(session.active_take("1.1.0").unwrap().take_number, 1);

        // Undo cue edit -> reverts back to narrator/neutral and clears user_override.
        session.undo().unwrap(); // undo select_take
        session.undo().unwrap(); // undo UpdateCue
        assert_eq!(session.cue("1.1.0").unwrap().cue.speaker, "narrator");
        assert!(!session.cue("1.1.0").unwrap().user_override);

        session.redo().unwrap();
        assert_eq!(session.cue("1.1.0").unwrap().cue.speaker, "Elena");
        assert!(session.cue("1.1.0").unwrap().user_override);

        session.validate_invariants().unwrap();
    }

    #[test]
    fn scene_patch_preserves_other_scenes_and_user_overrides() {
        let mut c1 = sample_cue_node("1.1.0", "1.1", 0, 0, 10);
        c1.user_override = true;
        c1.cue.mood = Mood::Anger;
        let c2 = sample_cue_node("1.2.0", "1.1", 1, 12, 22);
        let c3 = sample_cue_node("1.3.0", "1.2", 2, 25, 35);

        let mut session = StudioSession::with_cues(
            "Scenes",
            DirectionConfig::default(),
            vec![c1, c2, c3],
        )
        .unwrap();

        let mut p1 = CueSpec::neutral("1.1.0", "1.1");
        p1.mood = Mood::Relief;
        let mut p2 = CueSpec::neutral("1.2.0", "1.1");
        p2.mood = Mood::Fear;
        p2.intensity = 1;

        let updated = session.apply_scene_patch("1.1", vec![p1, p2]).unwrap();
        assert_eq!(updated, 1);
        assert_eq!(session.cue("1.1.0").unwrap().cue.mood, Mood::Anger); // override preserved
        assert_eq!(session.cue("1.2.0").unwrap().cue.mood, Mood::Fear); // patched
        assert_eq!(session.cue("1.3.0").unwrap().cue.mood, Mood::Neutral); // other scene untouched

        // Patching wrong scene fails atomically.
        let wrong = CueSpec::neutral("1.3.0", "1.2");
        assert!(matches!(
            session.apply_scene_patch("1.1", vec![wrong]),
            Err(StudioError::SceneMismatch { .. })
        ));

        // Undo reverts the scene patch cleanly.
        session.undo().unwrap();
        assert_eq!(session.cue("1.2.0").unwrap().cue.mood, Mood::Neutral);
    }

    #[test]
    fn validate_invariants_catches_invalid_offsets_and_speakers() {
        let c1 = sample_cue_node("1.1.0", "1.1", 0, 10, 20);
        let c2 = sample_cue_node("1.2.0", "1.1", 1, 15, 25); // overlaps c1
        assert!(matches!(
            StudioSession::with_cues("Bad", DirectionConfig::default(), vec![c1, c2]),
            Err(StudioError::InvalidOffsetOrder { .. })
        ));

        let mut c3 = sample_cue_node("1.1.0", "1.1", 0, 0, 10);
        c3.cue.speaker = "Ghost".to_string();
        assert!(matches!(
            StudioSession::with_cues("Bad", DirectionConfig::default(), vec![c3]),
            Err(StudioError::InvalidSpeaker(_))
        ));
    }

    #[test]
    fn snapshot_roundtrip_preserves_state() {
        let cues = vec![sample_cue_node("1.1.0", "1.1", 0, 0, 20)];
        let mut session = StudioSession::with_cues("Snap", DirectionConfig::default(), cues).unwrap();
        session
            .apply_edit(EditCommand::SetPronunciation {
                term: "Ceres".to_string(),
                reading: "SEER-eez".to_string(),
            })
            .unwrap();
        let json = session.to_snapshot_json().unwrap();
        let s2 = StudioSession::from_snapshot_json(&json).unwrap();
        assert_eq!(s2.pronunciations.get("Ceres").map(String::as_str), Some("SEER-eez"));
        assert_eq!(s2.cues.len(), 1);
    }
}
