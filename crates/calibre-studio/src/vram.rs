//! WASM-safe VRAM residency policy, budget planner, and phase-grouped batch scheduler.
//!
//! Always compiled (both native and `wasm32-unknown-unknown`) so the server, CLI,
//! desktop app, and Leptos WASM UI share identical residency semantics and defaults.

use serde::{Deserialize, Serialize};

use crate::dto::{ModelKind, SttEngineChoice, StudioPhase, TtsEngineChoice};

/// Default Ollama `keep_alive` window (seconds) during active direction waves (15 minutes).
pub const DEFAULT_KEEP_ALIVE_SECS: u64 = 900;

/// Default formatted Ollama `keep_alive` duration string matching [`DEFAULT_KEEP_ALIVE_SECS`].
pub const DEFAULT_KEEP_ALIVE: &str = "15m";

/// Default usable VRAM budget (MiB) leaving headroom on a 24 GB RTX 4090.
pub const DEFAULT_VRAM_BUDGET_MB: u32 = 22_500;

/// Reference VRAM budget (MiB) for low-VRAM GPUs (<= 12 GB).
pub const LOW_VRAM_BUDGET_MB: u32 = 12_000;

/// Default estimated KV-cache allocation (MiB) for adaptive scene batching.
pub const DEFAULT_KV_CACHE_MB: u32 = 1_024;

fn default_keep_alive_secs() -> u64 {
    DEFAULT_KEEP_ALIVE_SECS
}

fn default_vram_budget_mb() -> u32 {
    DEFAULT_VRAM_BUDGET_MB
}

/// Formats a `keep_alive` duration in seconds into an Ollama-compatible duration string.
pub fn format_keep_alive(secs: u64) -> String {
    if secs == 0 {
        "0".to_string()
    } else if secs.is_multiple_of(3600) {
        format!("{}h", secs / 3600)
    } else if secs.is_multiple_of(60) {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

/// Controls how LLM, TTS, and STT models are kept resident or evicted across pipeline phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum VramResidencyPolicy {
    /// Keep models warm across scenes, revisions, and queued books without tearing them down.
    KeepWarm {
        #[serde(default = "default_keep_alive_secs")]
        keep_alive_secs: u64,
    },
    /// Keep the LLM warm across all scenes and books in a direction wave, evicting once at the
    /// direction -> synthesis boundary only if combined footprints exceed `vram_budget_mb`.
    PhaseGrouped {
        #[serde(default = "default_vram_budget_mb")]
        vram_budget_mb: u32,
        #[serde(default = "default_keep_alive_secs")]
        keep_alive_secs: u64,
    },
    /// Strict low-VRAM mode (for <= 12 GB GPUs): evict models that are not needed for the next phase.
    EvictAfterPhase,
}

impl Default for VramResidencyPolicy {
    fn default() -> Self {
        Self::PhaseGrouped {
            vram_budget_mb: DEFAULT_VRAM_BUDGET_MB,
            keep_alive_secs: DEFAULT_KEEP_ALIVE_SECS,
        }
    }
}

impl VramResidencyPolicy {
    /// Default [`VramResidencyPolicy::KeepWarm`] preset (15 minutes).
    pub const fn keep_warm() -> Self {
        Self::KeepWarm {
            keep_alive_secs: DEFAULT_KEEP_ALIVE_SECS,
        }
    }

    /// Default [`VramResidencyPolicy::PhaseGrouped`] preset tuned for a 24 GB RTX 4090.
    pub const fn phase_grouped_24gb() -> Self {
        Self::PhaseGrouped {
            vram_budget_mb: DEFAULT_VRAM_BUDGET_MB,
            keep_alive_secs: DEFAULT_KEEP_ALIVE_SECS,
        }
    }

    /// Returns the configured idle keep-alive timeout in seconds (`0` for [`Self::EvictAfterPhase`]).
    pub const fn keep_alive_secs(self) -> u64 {
        match self {
            Self::KeepWarm { keep_alive_secs }
            | Self::PhaseGrouped {
                keep_alive_secs, ..
            } => keep_alive_secs,
            Self::EvictAfterPhase => 0,
        }
    }

    /// Returns the Ollama `keep_alive` string for active requests within a direction wave.
    ///
    /// For [`Self::EvictAfterPhase`], this still returns [`DEFAULT_KEEP_ALIVE`] so Ollama does
    /// not spin down mid-book before the explicit phase-boundary eviction runs.
    pub fn active_keep_alive(self) -> String {
        match self {
            Self::KeepWarm { keep_alive_secs }
            | Self::PhaseGrouped {
                keep_alive_secs, ..
            } => format_keep_alive(keep_alive_secs),
            Self::EvictAfterPhase => DEFAULT_KEEP_ALIVE.to_string(),
        }
    }
}

/// Estimated GPU VRAM footprint (MiB) for the pipeline's LLM, TTS, STT, and KV cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ModelFootprintMb {
    pub llm_mb: u32,
    pub tts_mb: u32,
    pub stt_mb: u32,
    pub kv_cache_mb: u32,
}

impl ModelFootprintMb {
    /// Returns the total combined VRAM footprint across LLM, KV cache, TTS, and STT.
    pub const fn total_mb(&self) -> u32 {
        self.llm_mb
            .saturating_add(self.kv_cache_mb)
            .saturating_add(self.tts_mb)
            .saturating_add(self.stt_mb)
    }

    /// Returns the VRAM footprint required while directing (`llm_mb + kv_cache_mb`).
    pub const fn llm_resident_mb(&self) -> u32 {
        self.llm_mb.saturating_add(self.kv_cache_mb)
    }

    /// Returns the VRAM footprint required by audio synthesis and verification (`tts_mb + stt_mb`).
    pub const fn audio_resident_mb(&self) -> u32 {
        self.tts_mb.saturating_add(self.stt_mb)
    }

    /// Estimates VRAM footprints from an optional LLM model tag and selected TTS/STT engines.
    pub fn estimate(
        llm_tag: Option<&str>,
        tts: TtsEngineChoice,
        stt: SttEngineChoice,
        kv_cache_mb: u32,
    ) -> Self {
        let llm_mb = estimate_llm_vram_mb(llm_tag);
        let tts_mb = estimate_tts_vram_mb(tts);
        let stt_mb = estimate_stt_vram_mb(stt);
        Self {
            llm_mb,
            tts_mb,
            stt_mb,
            kv_cache_mb,
        }
    }
}

/// Estimates LLM weight VRAM (MiB) from an Ollama tag or Hugging Face repo ID.
pub fn estimate_llm_vram_mb(model: Option<&str>) -> u32 {
    let Some(raw) = model.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0;
    };
    let lower = raw.to_ascii_lowercase();
    if lower.contains("uncensored") || lower.contains("gemma4") || lower.contains("deepseek-r1") {
        19_500
    } else if lower.contains("mistral-small") {
        15_000
    } else if lower.contains("phi4") {
        9_000
    } else if lower.contains("qwen4") || lower.contains("35b") {
        21_000
    } else if lower.contains("qwen3.8") || lower.contains("27b") {
        17_000
    } else {
        16_000
    }
}

/// Estimates TTS model VRAM (MiB) for GPU execution.
pub const fn estimate_tts_vram_mb(tts: TtsEngineChoice) -> u32 {
    match tts {
        TtsEngineChoice::Qwen3Tts1_7B => 4_600,
        TtsEngineChoice::Qwen3Tts0_6B => 1_800,
        TtsEngineChoice::OmniVoice => 2_400,
        TtsEngineChoice::Kokoro82M => 400,
    }
}

/// Estimates STT verification model VRAM (MiB) for GPU execution.
pub const fn estimate_stt_vram_mb(stt: SttEngineChoice) -> u32 {
    match stt {
        SttEngineChoice::WhisperTiny => 250,
        SttEngineChoice::WhisperBase => 450,
        SttEngineChoice::WhisperLargeV3Turbo => 2_000,
    }
}

/// Describes a model currently resident in GPU VRAM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResidentModel {
    pub name: String,
    pub kind: ModelKind,
    pub vram_mb: u32,
}

impl ResidentModel {
    pub fn new(name: impl Into<String>, kind: ModelKind, vram_mb: u32) -> Self {
        Self {
            name: name.into(),
            kind,
            vram_mb,
        }
    }
}

/// Decision emitted by [`VramBudgetPlanner::plan_transition`] at a phase boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ResidencyAction {
    /// Keep every currently resident model loaded while loading any missing model for the phase.
    KeepAllResident,
    /// Evict the listed resident models before loading the next phase's model(s).
    EvictThenLoad(Vec<String>),
    /// Required model(s) are already warm in VRAM; reuse them with zero loads and zero evictions.
    ReuseWarm,
}

impl ResidencyAction {
    /// Returns the list of model names to evict, or an empty slice if no eviction is required.
    pub fn evicted_models(&self) -> &[String] {
        match self {
            Self::EvictThenLoad(models) => models.as_slice(),
            Self::KeepAllResident | Self::ReuseWarm => &[],
        }
    }

    /// Returns `true` when this action triggers at least one model eviction.
    pub fn requires_eviction(&self) -> bool {
        match self {
            Self::EvictThenLoad(models) => !models.is_empty(),
            Self::KeepAllResident | Self::ReuseWarm => false,
        }
    }
}

/// Pure, WASM-safe VRAM residency planner that decides whether to reuse, keep resident, or evict
/// models when transitioning between [`StudioPhase`] values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VramBudgetPlanner {
    pub footprint: ModelFootprintMb,
}

impl VramBudgetPlanner {
    pub const fn new(footprint: ModelFootprintMb) -> Self {
        Self { footprint }
    }

    /// Computes the residency transition action given a `policy`, the models currently resident in
    /// VRAM, and the `next_phase` about to execute.
    pub fn plan_transition(
        &self,
        policy: VramResidencyPolicy,
        current_resident: &[ResidentModel],
        next_phase: StudioPhase,
    ) -> ResidencyAction {
        let has_llm = current_resident.iter().any(|m| m.kind == ModelKind::Llm);
        let has_tts = current_resident.iter().any(|m| m.kind == ModelKind::Tts);
        let has_stt = current_resident.iter().any(|m| m.kind == ModelKind::Stt);
        let resident_mb: u32 = current_resident
            .iter()
            .fold(0u32, |acc, m| acc.saturating_add(m.vram_mb));

        let phase_already_warm = match next_phase {
            StudioPhase::Direction => has_llm,
            StudioPhase::Synthesis => has_tts && (self.footprint.stt_mb == 0 || has_stt),
            StudioPhase::Verification => has_stt || self.footprint.stt_mb == 0,
            StudioPhase::Revision => has_tts || self.footprint.tts_mb == 0,
            StudioPhase::Mastering | StudioPhase::Complete => true,
        };

        match policy {
            VramResidencyPolicy::KeepWarm { .. } => {
                if phase_already_warm
                    && !matches!(next_phase, StudioPhase::Mastering | StudioPhase::Complete)
                {
                    ResidencyAction::ReuseWarm
                } else {
                    ResidencyAction::KeepAllResident
                }
            }
            VramResidencyPolicy::PhaseGrouped { vram_budget_mb, .. } => match next_phase {
                StudioPhase::Mastering | StudioPhase::Complete => ResidencyAction::KeepAllResident,
                StudioPhase::Direction => {
                    if has_llm {
                        return ResidencyAction::ReuseWarm;
                    }
                    let needed = resident_mb.saturating_add(self.footprint.llm_resident_mb());
                    if needed <= vram_budget_mb {
                        ResidencyAction::KeepAllResident
                    } else {
                        evict_matching(current_resident, |kind| kind != ModelKind::Llm)
                    }
                }
                StudioPhase::Synthesis => {
                    let missing_tts = if has_tts { 0 } else { self.footprint.tts_mb };
                    let missing_stt = if has_stt { 0 } else { self.footprint.stt_mb };
                    if missing_tts == 0 && missing_stt == 0 {
                        return ResidencyAction::ReuseWarm;
                    }
                    let needed = resident_mb
                        .saturating_add(missing_tts)
                        .saturating_add(missing_stt);
                    if needed <= vram_budget_mb {
                        ResidencyAction::KeepAllResident
                    } else {
                        // Evict LLM once at the direction -> synthesis boundary.
                        evict_matching(current_resident, |kind| kind == ModelKind::Llm)
                    }
                }
                StudioPhase::Verification => {
                    if has_stt || self.footprint.stt_mb == 0 {
                        return ResidencyAction::ReuseWarm;
                    }
                    let needed = resident_mb.saturating_add(self.footprint.stt_mb);
                    if needed <= vram_budget_mb {
                        ResidencyAction::KeepAllResident
                    } else {
                        evict_matching(current_resident, |kind| kind == ModelKind::Llm)
                    }
                }
                StudioPhase::Revision => {
                    if has_tts || self.footprint.tts_mb == 0 {
                        return ResidencyAction::ReuseWarm;
                    }
                    let needed = resident_mb.saturating_add(self.footprint.tts_mb);
                    if needed <= vram_budget_mb {
                        ResidencyAction::KeepAllResident
                    } else {
                        evict_matching(current_resident, |kind| kind == ModelKind::Llm)
                    }
                }
            },
            VramResidencyPolicy::EvictAfterPhase => match next_phase {
                StudioPhase::Mastering | StudioPhase::Complete => {
                    evict_matching(current_resident, |_| true)
                }
                StudioPhase::Direction => {
                    let evict = evict_matching(current_resident, |kind| kind != ModelKind::Llm);
                    if evict.requires_eviction() {
                        evict
                    } else if has_llm {
                        ResidencyAction::ReuseWarm
                    } else {
                        ResidencyAction::KeepAllResident
                    }
                }
                StudioPhase::Synthesis => {
                    let evict = evict_matching(current_resident, |kind| {
                        kind != ModelKind::Tts && kind != ModelKind::Stt
                    });
                    if evict.requires_eviction() {
                        evict
                    } else if has_tts && (self.footprint.stt_mb == 0 || has_stt) {
                        ResidencyAction::ReuseWarm
                    } else {
                        ResidencyAction::KeepAllResident
                    }
                }
                StudioPhase::Verification => {
                    let evict = evict_matching(current_resident, |kind| kind != ModelKind::Stt);
                    if evict.requires_eviction() {
                        evict
                    } else if has_stt {
                        ResidencyAction::ReuseWarm
                    } else {
                        ResidencyAction::KeepAllResident
                    }
                }
                StudioPhase::Revision => {
                    let evict = evict_matching(current_resident, |kind| kind != ModelKind::Tts);
                    if evict.requires_eviction() {
                        evict
                    } else if has_tts {
                        ResidencyAction::ReuseWarm
                    } else {
                        ResidencyAction::KeepAllResident
                    }
                }
            },
        }
    }
}

fn evict_matching<F>(resident: &[ResidentModel], predicate: F) -> ResidencyAction
where
    F: Fn(ModelKind) -> bool,
{
    let names: Vec<String> = resident
        .iter()
        .filter(|m| predicate(m.kind))
        .map(|m| m.name.clone())
        .collect();
    if names.is_empty() {
        ResidencyAction::KeepAllResident
    } else {
        ResidencyAction::EvictThenLoad(names)
    }
}

/// One scheduled book step inside a [`PhaseGroupedBatchPlan`] wave.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchStep {
    pub book_id: String,
    pub phase: StudioPhase,
    pub action: ResidencyAction,
}

/// Schedules a queue of `N` books into two warm GPU waves:
/// 1. **Direction wave**: direct all `N` books on a single warm LLM load (0 reloads).
/// 2. **Optional single VRAM handoff**: evict the LLM once only if required by policy/budget.
/// 3. **Synthesis & verification wave**: synthesize & verify all `N` books on a single warm TTS+STT load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhaseGroupedBatchPlan {
    pub policy: VramResidencyPolicy,
    pub footprint: ModelFootprintMb,
    pub direction_wave: Vec<BatchStep>,
    pub phase_handoff: ResidencyAction,
    pub synthesis_wave: Vec<BatchStep>,
    pub total_evictions: usize,
    pub llm_loads: usize,
    pub audio_loads: usize,
}

impl PhaseGroupedBatchPlan {
    /// Builds a phase-grouped schedule for `book_ids`.
    pub fn build(
        book_ids: &[String],
        policy: VramResidencyPolicy,
        footprint: ModelFootprintMb,
        llm_model: &str,
        tts_model: &str,
        stt_model: &str,
    ) -> Self {
        if book_ids.is_empty() {
            return Self {
                policy,
                footprint,
                direction_wave: Vec::new(),
                phase_handoff: ResidencyAction::KeepAllResident,
                synthesis_wave: Vec::new(),
                total_evictions: 0,
                llm_loads: 0,
                audio_loads: 0,
            };
        }

        let planner = VramBudgetPlanner::new(footprint);
        let mut resident: Vec<ResidentModel> = Vec::new();
        let mut total_evictions = 0usize;
        let mut llm_loads = 0usize;
        let mut audio_loads = 0usize;

        // Wave 1: Direct all queued books with a single warm LLM load.
        let mut direction_wave = Vec::with_capacity(book_ids.len());
        for book_id in book_ids {
            let action = planner.plan_transition(policy, &resident, StudioPhase::Direction);
            if let ResidencyAction::EvictThenLoad(ref evicted) = action {
                total_evictions = total_evictions.saturating_add(evicted.len());
                resident.retain(|m| !evicted.contains(&m.name));
            }
            if !resident.iter().any(|m| m.kind == ModelKind::Llm) {
                llm_loads = llm_loads.saturating_add(1);
                resident.push(ResidentModel::new(
                    llm_model,
                    ModelKind::Llm,
                    footprint.llm_resident_mb(),
                ));
            }
            direction_wave.push(BatchStep {
                book_id: book_id.clone(),
                phase: StudioPhase::Direction,
                action,
            });
        }

        // Single phase-boundary handoff: direction -> synthesis+verification.
        let phase_handoff = planner.plan_transition(policy, &resident, StudioPhase::Synthesis);
        if let ResidencyAction::EvictThenLoad(ref evicted) = phase_handoff {
            total_evictions = total_evictions.saturating_add(evicted.len());
            resident.retain(|m| !evicted.contains(&m.name));
        }

        let mut loaded_audio = false;
        if footprint.tts_mb > 0 && !resident.iter().any(|m| m.kind == ModelKind::Tts) {
            resident.push(ResidentModel::new(
                tts_model,
                ModelKind::Tts,
                footprint.tts_mb,
            ));
            loaded_audio = true;
        }
        if footprint.stt_mb > 0 && !resident.iter().any(|m| m.kind == ModelKind::Stt) {
            resident.push(ResidentModel::new(
                stt_model,
                ModelKind::Stt,
                footprint.stt_mb,
            ));
            loaded_audio = true;
        }
        if loaded_audio || (footprint.tts_mb == 0 && footprint.stt_mb == 0) {
            audio_loads = 1;
        }

        // Wave 2: Synthesize & verify all queued books with warm TTS+STT.
        let mut synthesis_wave = Vec::with_capacity(book_ids.len());
        for book_id in book_ids {
            let action = planner.plan_transition(policy, &resident, StudioPhase::Synthesis);
            synthesis_wave.push(BatchStep {
                book_id: book_id.clone(),
                phase: StudioPhase::Synthesis,
                action,
            });
        }

        Self {
            policy,
            footprint,
            direction_wave,
            phase_handoff,
            synthesis_wave,
            total_evictions,
            llm_loads,
            audio_loads,
        }
    }
}
