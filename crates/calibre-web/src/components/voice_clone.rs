//! Guided 3-step "Clone Your Own Voice" Wizard (rendered in both Settings and Voicebox Studio).
//!
//! - Step 1: Record directly with your microphone (via `js_sys::Reflect` on
//!   `navigator.mediaDevices.getUserMedia` + Web Audio PCM capture + pure-Rust WAV encoder)
//!   with 3 warm guided prompts from `GUIDED_VOICE_PROMPTS`, OR upload 1–8 audio files with
//!   optional transcripts.
//! - Step 2: Choose natural neural engine (`Both OmniVoice + Qwen3-TTS`, `OmniVoice`,
//!   `Qwen3-TTS 1.7B`, or `Qwen3-TTS 0.6B`).
//! - Step 3: Audition ("Hear My Voice") via `/api/ai/voices/{id}/preview` and set as default.
//!
//! Also lists active user-cloned voices and Design personas (`Design · Composite`,
//! `Design · Aha`, `Design · Remielle`, `Design · Furina`) with engine badges, "Add Sample",
//! and "Delete" actions.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use calibre_studio::voice_cloning::{
    ClipValidationReport, DEFAULT_CLONE_GAP_MS, OMNIVOICE_MAX_CLIP_SECS, OMNIVOICE_MIN_CLIP_SECS,
    VOICEBOX_DEFAULT_FADE_MS, VOICEBOX_MAX_COMPOSITE_SECS, VOICEBOX_RECOMMENDED_COMPOSITE_SECS,
    VoiceboxCompositeMetadata,
};
use calibre_studio::voice_judge::{
    BlindPairComparison, BlindPairRequest, BlindPairWinner, CrossModelVoiceJudgePanel,
    VoiceAcousticMetrics, VoiceJudgeDecision, VoicePerformanceJudgeRequest,
    VoiceRevisionAction,
};
use gloo_net::http::Request;
use gloo_timers::future::TimeoutFuture;
use js_sys::{Array, Float32Array, Function, Reflect};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    Blob, BlobPropertyBag, FileReader, HtmlInputElement, ProgressEvent, RequestCredentials, Url,
};

use crate::api_types::{
    CloneEngineTarget, CreateClonedVoiceRequest, DEFAULT_CLONE_SAMPLE_RATE, GUIDED_VOICE_PROMPTS,
    VoicePreviewRequestDto, VoiceProfileDto, VoiceSampleInput, base64_encode_bytes,
    encode_pcm_f32_to_wav_i16,
};
use crate::components::a11y::{A11yPreferences, HelpTip, LiveAnnouncer};
use crate::state::{AppState, ToastKind};

fn dedup_voices(list: Vec<VoiceProfileDto>) -> Vec<VoiceProfileDto> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(list.len());
    for v in list {
        let key = v.id.trim().to_ascii_lowercase();
        if seen.insert(key) {
            out.push(v);
        }
    }
    out
}

fn dedup_personas(list: Vec<DesignPersonaDto>) -> Vec<DesignPersonaDto> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(list.len());
    for p in list {
        let key = p.key.trim().to_ascii_lowercase();
        if seen.insert(key) {
            out.push(p);
        }
    }
    out
}

fn friendly_voice_error(err: &str) -> String {
    if !err.starts_with("HTTP ") && crate::format::is_network_error(err) {
        "Unable to reach your library server right now. Check that it is running and click Retry."
            .to_string()
    } else {
        err.to_string()
    }
}

fn focus_element_by_id(id: &str) {
    if let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(id))
        && let Ok(f) = Reflect::get(el.as_ref(), &JsValue::from_str("focus"))
            .and_then(|v| v.dyn_into::<Function>())
    {
        let _ = f.call0(el.as_ref());
    }
}

const MAX_SAMPLES: usize = 8;
const KEY_DEFAULT_VOICE_ID: &str = "calibre_web_default_voice_id";

#[derive(Debug, Clone, PartialEq)]
struct StagedClip {
    id: u64,
    label: String,
    transcript: String,
    audio_wav_base64: String,
    duration_hint: String,
    validation: Option<ValidateClipResponseDto>,
    validating: bool,
    validation_error: Option<String>,
}

// ---------------------------------------------------------------------------
// Self-contained Studio Voice DTOs & fetch helpers (kept inside voice_clone.rs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignPersonaClipDto {
    pub id: String,
    pub label: String,
    pub path: String,
    pub transcript: String,
    #[serde(default)]
    pub duration_s: Option<f32>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub omnivoice_range_ok: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignPersonaDto {
    pub key: String,
    pub voice_id: String,
    pub display_name: String,
    #[serde(default)]
    pub composite_reference: Option<String>,
    #[serde(default)]
    pub composite_transcript: Option<String>,
    #[serde(default)]
    pub composite_duration_s: Option<f32>,
    #[serde(default = "default_gap_ms")]
    pub composite_gap_ms: u32,
    #[serde(default)]
    pub voicebox_headroom_ok: bool,
    #[serde(default)]
    pub voicebox_max_ok: bool,
    #[serde(default)]
    pub clip_count: usize,
    #[serde(default)]
    pub clips: Vec<DesignPersonaClipDto>,
}

fn default_gap_ms() -> u32 {
    DEFAULT_CLONE_GAP_MS
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignPersonasResponseDto {
    pub bundle_available: bool,
    pub voice_id: String,
    pub display_name: String,
    pub engine: String,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub upstream_repo: Option<String>,
    #[serde(default)]
    pub composite_reference: Option<String>,
    #[serde(default)]
    pub composite_duration_s: Option<f32>,
    #[serde(default = "default_gap_ms")]
    pub composite_gap_ms: u32,
    pub recommended_composite_secs: f32,
    pub max_composite_secs: f32,
    pub omnivoice_min_clip_secs: f32,
    pub omnivoice_max_clip_secs: f32,
    #[serde(default)]
    pub personas: Vec<DesignPersonaDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ValidateClipRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_wav_base64: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub composite: Option<VoiceboxCompositeMetadata>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValidateClipResponseDto {
    #[serde(default)]
    pub label: Option<String>,
    pub omnivoice: ClipValidationReport,
    pub voicebox: ClipValidationReport,
    pub omnivoice_valid: bool,
    pub omnivoice_optimal: bool,
    pub voicebox_valid: bool,
    pub voicebox_optimal: bool,
    pub overall_valid: bool,
    pub composite_metadata: VoiceboxCompositeMetadata,
}

#[derive(Debug, Clone, Serialize)]
pub struct StudioVoiceJudgeRequestDto {
    pub performance: VoicePerformanceJudgeRequest,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blind_pair: Option<BlindPairRequest>,
    #[serde(default)]
    pub judge_models: Vec<String>,
    pub use_ollama: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudioVoiceJudgeResponseDto {
    pub evaluation_mode: String,
    pub sample_id: String,
    pub persona_id: String,
    pub engine: String,
    pub synthesis_model: String,
    pub metrics: VoiceAcousticMetrics,
    pub hard_acoustic_issues: bool,
    pub panel: CrossModelVoiceJudgePanel,
    #[serde(default)]
    pub blind_comparison: Option<BlindPairComparison>,
    #[serde(default)]
    pub warning: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApiErrorEnvelope {
    error: String,
}

fn studio_credentials(base_url: &str) -> RequestCredentials {
    if base_url.is_empty() {
        RequestCredentials::SameOrigin
    } else {
        RequestCredentials::Include
    }
}

async fn parse_studio_response<T: DeserializeOwned>(
    resp: gloo_net::http::Response,
) -> Result<T, String> {
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("Failed reading response body: {e}"))?;
    if (200..300).contains(&status) {
        serde_json::from_str::<T>(&text)
            .map_err(|e| format!("Invalid JSON response ({status}): {e}"))
    } else if let Ok(err) = serde_json::from_str::<ApiErrorEnvelope>(&text) {
        Err(format!("HTTP {status}: {}", err.error))
    } else if text.trim().is_empty() {
        Err(format!("HTTP {status}"))
    } else {
        Err(format!("HTTP {status}: {text}"))
    }
}

pub async fn fetch_design_personas(
    client: &crate::api::ApiClient,
) -> Result<DesignPersonasResponseDto, String> {
    let mut req = Request::get(&client.url("/api/studio/voice/personas"))
        .credentials(studio_credentials(&client.base_url));
    if let Some(tok) = &client.token {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    parse_studio_response(resp).await
}

pub async fn post_validate_clip(
    client: &crate::api::ApiClient,
    payload: &ValidateClipRequestDto,
) -> Result<ValidateClipResponseDto, String> {
    let mut req = Request::post(&client.url("/api/studio/voice/validate-clip"))
        .credentials(studio_credentials(&client.base_url));
    if let Some(tok) = &client.token {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    let req = req
        .json(payload)
        .map_err(|e| format!("Request serialization failed: {e}"))?;
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    parse_studio_response(resp).await
}

pub async fn post_voice_judge(
    client: &crate::api::ApiClient,
    payload: &StudioVoiceJudgeRequestDto,
) -> Result<StudioVoiceJudgeResponseDto, String> {
    let mut req = Request::post(&client.url("/api/studio/voice/judge"))
        .credentials(studio_credentials(&client.base_url));
    if let Some(tok) = &client.token {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    let req = req
        .json(payload)
        .map_err(|e| format!("Request serialization failed: {e}"))?;
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    parse_studio_response(resp).await
}

fn default_fallback_personas() -> Vec<DesignPersonaDto> {
    [
        ("composite", "design-omnivoice", "Design · Composite"),
        ("aha", "design-aha", "Design · Aha"),
        ("remielle", "design-remielle", "Design · Remielle"),
        ("furina", "design-furina", "Design · Furina"),
    ]
    .into_iter()
    .map(|(k, vid, name)| DesignPersonaDto {
        key: k.to_string(),
        voice_id: vid.to_string(),
        display_name: name.to_string(),
        composite_reference: None,
        composite_transcript: None,
        composite_duration_s: None,
        composite_gap_ms: DEFAULT_CLONE_GAP_MS,
        voicebox_headroom_ok: true,
        voicebox_max_ok: true,
        clip_count: 0,
        clips: Vec::new(),
    })
    .collect()
}

fn revision_action_label(action: VoiceRevisionAction) -> &'static str {
    match action {
        VoiceRevisionAction::RespliceClip => "resplice_clip",
        VoiceRevisionAction::TrimSilence => "trim_silence",
        VoiceRevisionAction::AdjustFade => "adjust_fade",
        VoiceRevisionAction::NormalizePeak => "normalize_peak",
        VoiceRevisionAction::UpdateRefTranscript => "update_ref_transcript",
        VoiceRevisionAction::ReplacePromptClip => "replace_prompt_clip",
        VoiceRevisionAction::RebalanceComposite => "rebalance_composite",
        VoiceRevisionAction::TuneInstructPrompt => "tune_instruct_prompt",
        VoiceRevisionAction::SwitchEngine => "switch_engine",
        VoiceRevisionAction::AdjustSpeedOrSeed => "adjust_speed_or_seed",
    }
}

fn decision_badge_class(decision: VoiceJudgeDecision) -> &'static str {
    match decision {
        VoiceJudgeDecision::Pass => "badge badge-ok",
        VoiceJudgeDecision::NeedsRevision => "badge badge-warn",
        VoiceJudgeDecision::Reject => "badge badge-danger",
    }
}

fn decision_label(decision: VoiceJudgeDecision) -> &'static str {
    match decision {
        VoiceJudgeDecision::Pass => "PASS",
        VoiceJudgeDecision::NeedsRevision => "NEEDS REVISION",
        VoiceJudgeDecision::Reject => "REJECT",
    }
}

struct MicHandle {
    ctx: js_sys::Object,
    stream: js_sys::Object,
    source: js_sys::Object,
    processor: js_sys::Object,
    _callback: Closure<dyn FnMut(JsValue)>,
    samples: Rc<RefCell<Vec<f32>>>,
    sample_rate: u32,
}

impl MicHandle {
    fn stop_and_encode(&self) -> (Vec<u8>, f32) {
        if let Ok(disconnect_fn) = Reflect::get(&self.processor, &JsValue::from_str("disconnect"))
            && let Ok(f) = disconnect_fn.dyn_into::<Function>()
        {
            let _ = f.call0(&self.processor);
        }
        if let Ok(disconnect_fn) = Reflect::get(&self.source, &JsValue::from_str("disconnect"))
            && let Ok(f) = disconnect_fn.dyn_into::<Function>()
        {
            let _ = f.call0(&self.source);
        }
        if let Ok(get_tracks) = Reflect::get(&self.stream, &JsValue::from_str("getTracks"))
            && let Ok(f) = get_tracks.dyn_into::<Function>()
            && let Ok(tracks_val) = f.call0(&self.stream)
        {
            let arr = Array::from(&tracks_val);
            for i in 0..arr.length() {
                let track = arr.get(i);
                if let Ok(stop_val) = Reflect::get(&track, &JsValue::from_str("stop"))
                    && let Ok(stop_fn) = stop_val.dyn_into::<Function>()
                {
                    let _ = stop_fn.call0(&track);
                }
            }
        }
        if let Ok(close_val) = Reflect::get(&self.ctx, &JsValue::from_str("close"))
            && let Ok(close_fn) = close_val.dyn_into::<Function>()
        {
            let _ = close_fn.call0(&self.ctx);
        }

        let buf = self.samples.borrow();
        let sr = self.sample_rate.max(8_000);
        let dur_secs = buf.len() as f32 / sr as f32;
        let wav = if buf.is_empty() {
            encode_pcm_f32_to_wav_i16(&[], DEFAULT_CLONE_SAMPLE_RATE)
        } else {
            encode_pcm_f32_to_wav_i16(&buf, sr)
        };
        (wav, dur_secs)
    }
}

async fn start_mic_capture(
    level_sig: RwSignal<f32>,
) -> Result<MicHandle, String> {
    let win = web_sys::window().ok_or_else(|| "Browser window unavailable.".to_string())?;
    let nav = win.navigator();
    let md = Reflect::get(nav.as_ref(), &JsValue::from_str("mediaDevices"))
        .map_err(|_| "Microphone API is unavailable in this browser or context (requires HTTPS or localhost).".to_string())?;
    if md.is_undefined() || md.is_null() {
        return Err("Microphone API is unavailable in this browser. You can upload WAV audio files instead.".to_string());
    }
    let gum_val = Reflect::get(&md, &JsValue::from_str("getUserMedia"))
        .map_err(|_| "getUserMedia is not supported in this browser.".to_string())?;
    let gum_fn = gum_val
        .dyn_into::<Function>()
        .map_err(|_| "getUserMedia is not callable.".to_string())?;

    let constraints = js_sys::Object::new();
    let _ = Reflect::set(&constraints, &JsValue::from_str("audio"), &JsValue::TRUE);
    let _ = Reflect::set(&constraints, &JsValue::from_str("video"), &JsValue::FALSE);
    let promise_val = gum_fn
        .call1(&md, &constraints)
        .map_err(|e| format!("Could not request microphone access: {e:?}"))?;
    let promise = promise_val
        .dyn_into::<js_sys::Promise>()
        .map_err(|_| "Microphone permission request returned an unexpected value.".to_string())?;
    let stream_val = wasm_bindgen_futures::JsFuture::from(promise)
        .await
        .map_err(|_| "Microphone permission was denied or no microphone was found. You can upload WAV files below instead.".to_string())?;
    let stream = stream_val
        .dyn_into::<js_sys::Object>()
        .map_err(|_| "Invalid media stream returned.".to_string())?;

    let ctx_ctor = Reflect::get(&js_sys::global(), &JsValue::from_str("AudioContext"))
        .or_else(|_| Reflect::get(&js_sys::global(), &JsValue::from_str("webkitAudioContext")))
        .map_err(|_| "Web Audio API is unavailable in this browser.".to_string())?;
    let ctx_fn = ctx_ctor
        .dyn_into::<Function>()
        .map_err(|_| "AudioContext constructor unavailable.".to_string())?;
    let ctx = Reflect::construct(&ctx_fn, &Array::new())
        .map_err(|e| format!("Failed creating AudioContext: {e:?}"))?
        .dyn_into::<js_sys::Object>()
        .map_err(|_| "AudioContext creation failed.".to_string())?;

    let sr = Reflect::get(&ctx, &JsValue::from_str("sampleRate"))
        .ok()
        .and_then(|v| v.as_f64())
        .map(|v| v.round() as u32)
        .unwrap_or(DEFAULT_CLONE_SAMPLE_RATE);

    let create_src = Reflect::get(&ctx, &JsValue::from_str("createMediaStreamSource"))
        .and_then(|v| v.dyn_into::<Function>().map_err(|e| JsValue::from(e)))
        .map_err(|_| "createMediaStreamSource unavailable.".to_string())?;
    let source = create_src
        .call1(&ctx, &stream)
        .map_err(|e| format!("Failed attaching microphone stream: {e:?}"))?
        .dyn_into::<js_sys::Object>()
        .map_err(|_| "Invalid audio source node.".to_string())?;

    let create_proc = Reflect::get(&ctx, &JsValue::from_str("createScriptProcessor"))
        .and_then(|v| v.dyn_into::<Function>().map_err(|e| JsValue::from(e)))
        .map_err(|_| "Audio capture processor unavailable.".to_string())?;
    let proc_node = create_proc
        .call3(
            &ctx,
            &JsValue::from_f64(4096.0),
            &JsValue::from_f64(1.0),
            &JsValue::from_f64(1.0),
        )
        .map_err(|e| format!("Failed creating capture processor: {e:?}"))?
        .dyn_into::<js_sys::Object>()
        .map_err(|_| "Invalid capture processor.".to_string())?;

    let samples = Rc::new(RefCell::new(Vec::<f32>::new()));
    let samples_cb = samples.clone();
    let cb = Closure::wrap(Box::new(move |ev: JsValue| {
        if let Ok(input_buf) = Reflect::get(&ev, &JsValue::from_str("inputBuffer"))
            && let Ok(get_ch) = Reflect::get(&input_buf, &JsValue::from_str("getChannelData"))
            && let Ok(get_ch_fn) = get_ch.dyn_into::<Function>()
            && let Ok(ch_val) = get_ch_fn.call1(&input_buf, &JsValue::from_f64(0.0))
            && let Ok(arr) = ch_val.dyn_into::<Float32Array>()
        {
            let mut chunk = vec![0.0f32; arr.length() as usize];
            arr.copy_to(&mut chunk);
            let mut sum_sq = 0.0f32;
            for &s in &chunk {
                sum_sq += s * s;
            }
            let rms = if chunk.is_empty() {
                0.0
            } else {
                (sum_sq / chunk.len() as f32).sqrt()
            };
            level_sig.set((rms * 4.5).clamp(0.0, 1.0));
            samples_cb.borrow_mut().extend_from_slice(&chunk);
        }
    }) as Box<dyn FnMut(JsValue)>);

    let _ = Reflect::set(
        &proc_node,
        &JsValue::from_str("onaudioprocess"),
        cb.as_ref().unchecked_ref(),
    );

    if let Ok(connect_val) = Reflect::get(&source, &JsValue::from_str("connect"))
        && let Ok(connect_fn) = connect_val.dyn_into::<Function>()
    {
        let _ = connect_fn.call1(&source, &proc_node);
    }
    if let Ok(dest) = Reflect::get(&ctx, &JsValue::from_str("destination"))
        && let Ok(connect_val) = Reflect::get(&proc_node, &JsValue::from_str("connect"))
        && let Ok(connect_fn) = connect_val.dyn_into::<Function>()
    {
        let _ = connect_fn.call1(&proc_node, &dest);
    }

    Ok(MicHandle {
        ctx,
        stream,
        source,
        processor: proc_node,
        _callback: cb,
        samples,
        sample_rate: sr,
    })
}

fn strip_data_url_prefix(data_url: &str) -> String {
    if let Some((_, b64)) = data_url.split_once(",") {
        b64.trim().to_string()
    } else {
        data_url.trim().to_string()
    }
}

fn create_wav_object_url(wav: &[u8]) -> Result<String, String> {
    let arr = js_sys::Uint8Array::from(wav);
    let parts = Array::of1(&arr.buffer());
    let bag = BlobPropertyBag::new();
    bag.set_type("audio/wav");
    let blob = Blob::new_with_buffer_source_sequence_and_options(&parts, &bag)
        .map_err(|e| format!("Failed creating audio blob: {e:?}"))?;
    Url::create_object_url_with_blob(&blob)
        .map_err(|e| format!("Failed creating playback URL: {e:?}"))
}

fn revoke_object_url_safe(url: &str) {
    let _ = Url::revoke_object_url(url);
}

fn play_audio_safe(el: &web_sys::HtmlAudioElement) {
    if let Ok(promise) = el.play() {
        spawn_local(async move {
            let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
        });
    }
}

fn engine_badge_label(id: &str) -> &'static str {
    match id {
        "omnivoice" => "OmniVoice",
        "qwen3_tts_1_7b" => "Qwen3-TTS 1.7B",
        "qwen3_tts_0_6b" => "Qwen3-TTS 0.6B",
        _ => "Neural TTS",
    }
}

fn load_default_voice_id() -> String {
    crate::state::load_storage(KEY_DEFAULT_VOICE_ID)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| crate::api_types::DEFAULT_DESIGN_VOICE_ID.to_string())
}

#[component]
pub fn VoiceCloneWizard(
    #[prop(optional)] compact_id: Option<&'static str>,
    #[prop(optional)] show_design_personas: Option<bool>,
) -> impl IntoView {
    let state = expect_context::<AppState>();
    let announcer = expect_context::<LiveAnnouncer>();
    let include_design_personas = show_design_personas.unwrap_or(true);
    let id_prefix = compact_id.unwrap_or("vc");

    let step = RwSignal::new(1u8);
    let voice_name = RwSignal::new(String::new());
    let voice_desc = RwSignal::new(String::new());
    let voice_lang = RwSignal::new("en".to_string());
    let engine_target = RwSignal::new(CloneEngineTarget::Both);
    let set_as_default = RwSignal::new(true);

    let active_prompt_idx = RwSignal::new(0usize);
    let staged_clips = RwSignal::new(Vec::<StagedClip>::new());
    let next_clip_id = RwSignal::new(1u64);

    let recording = RwSignal::new(false);
    let rec_secs = RwSignal::new(0u32);
    let rec_level = RwSignal::new(0.0f32);
    let mic_error = RwSignal::new(None::<String>);
    let mic_handle: StoredValue<Option<MicHandle>, LocalStorage> = StoredValue::new_local(None);

    let creating = RwSignal::new(false);
    let created_voice_id = RwSignal::new(None::<String>);
    let created_voice_name = RwSignal::new(String::new());
    let preview_engine = RwSignal::new("omnivoice".to_string());
    let preview_busy = RwSignal::new(false);
    let preview_audio_url = RwSignal::new(None::<String>);
    let preview_audio_label = RwSignal::new(String::new());
    let preview_audio_ref = NodeRef::<leptos::html::Audio>::new();
    let prev_preview_url: StoredValue<Option<String>, LocalStorage> = StoredValue::new_local(None);
    let wizard_error = RwSignal::new(None::<String>);
    let alive: StoredValue<Arc<AtomicBool>> = StoredValue::new(Arc::new(AtomicBool::new(true)));
    on_cleanup(move || {
        alive.get_value().store(false, Ordering::Release);
        prev_preview_url.update_value(|slot| {
            if let Some(old) = slot.take() {
                revoke_object_url_safe(&old);
            }
        });
    });

    let clear_preview_audio = move || {
        prev_preview_url.update_value(|slot| {
            if let Some(old) = slot.take() {
                revoke_object_url_safe(&old);
            }
        });
        preview_audio_url.set(None);
        preview_audio_label.set(String::new());
    };

    // Attempt autoplay whenever a new preview blob URL mounts in the visible <audio controls> bar.
    // If WebKitGTK blocks autoplay, the user still sees and can press Play directly.
    Effect::new(move |_| {
        let has_url = preview_audio_url.get().is_some();
        let audio_opt = preview_audio_ref.get();
        if has_url && let Some(el) = audio_opt {
            el.load();
            play_audio_safe(&el);
        }
    });

    let voices = RwSignal::new(Vec::<VoiceProfileDto>::new());
    let loading_voices = RwSignal::new(false);
    let voices_error = RwSignal::new(None::<String>);
    let default_voice_id = RwSignal::new(load_default_voice_id());
    let add_sample_target = RwSignal::new(None::<String>);

    let refresh_voices = move |announce_result: bool| {
        let client = state.client();
        loading_voices.set(true);
        voices_error.set(None);
        spawn_local(async move {
            match client.list_ai_voices().await {
                Ok(list) => {
                    let deduped = dedup_voices(list);
                    let count = deduped.len();
                    voices.set(deduped);
                    if announce_result {
                        let msg = format!("Voices refreshed ({count})");
                        state.push_toast(msg.clone(), ToastKind::Ok);
                        announcer.announce_polite(&msg);
                    }
                }
                Err(err) => {
                    let msg = friendly_voice_error(&err);
                    voices_error.set(Some(msg.clone()));
                    if announce_result {
                        state.push_toast(msg.clone(), ToastKind::Error);
                    }
                    announcer.announce_assertive(&msg);
                }
            }
            loading_voices.set(false);
        });
    };

    let persist_default_voice = move |vid: String, ok_msg: &'static str| {
        crate::state::save_storage(KEY_DEFAULT_VOICE_ID, &vid);
        default_voice_id.set(vid.clone());
        let client = state.client();
        spawn_local(async move {
            match client.get_ai_config().await {
                Ok(mut cfg) => {
                    cfg.default_voice_id = vid;
                    match client.put_ai_config(&cfg).await {
                        Ok(_) => {
                            state.push_toast(ok_msg, ToastKind::Ok);
                            announcer.announce_polite(ok_msg);
                        }
                        Err(err) => {
                            let msg = format!(
                                "Saved locally, but server update failed: {}",
                                friendly_voice_error(&err)
                            );
                            wizard_error.set(Some(msg.clone()));
                            state.push_toast(msg, ToastKind::Error);
                        }
                    }
                }
                Err(err) => {
                    let msg = format!(
                        "Saved locally, but could not load voice settings: {}",
                        friendly_voice_error(&err)
                    );
                    wizard_error.set(Some(msg.clone()));
                    state.push_toast(msg, ToastKind::Error);
                }
            }
        });
    };

    Effect::new(move |_| {
        refresh_voices(false);
    });

    let trigger_clip_validation = move |cid: u64, label: String, b64: String| {
        let client = state.client();
        staged_clips.update(|l| {
            if let Some(c) = l.iter_mut().find(|c| c.id == cid) {
                c.validating = true;
                c.validation_error = None;
            }
        });
        spawn_local(async move {
            let req = ValidateClipRequestDto {
                label: Some(label),
                audio_wav_base64: Some(b64),
                composite: Some(VoiceboxCompositeMetadata {
                    clip_count: 1,
                    gap_ms: DEFAULT_CLONE_GAP_MS,
                    fade_in_ms: VOICEBOX_DEFAULT_FADE_MS,
                    fade_out_ms: VOICEBOX_DEFAULT_FADE_MS,
                    cosine_fade: true,
                }),
            };
            match post_validate_clip(&client, &req).await {
                Ok(report) => {
                    let dur_hint = format!("{:.2}s", report.omnivoice.duration_s);
                    staged_clips.update(|l| {
                        if let Some(c) = l.iter_mut().find(|c| c.id == cid) {
                            c.duration_hint = dur_hint;
                            c.validation = Some(report);
                            c.validating = false;
                            c.validation_error = None;
                        }
                    });
                }
                Err(err) => {
                    staged_clips.update(|l| {
                        if let Some(c) = l.iter_mut().find(|c| c.id == cid) {
                            c.validating = false;
                            c.validation_error = Some(err);
                        }
                    });
                }
            }
        });
    };

    let on_toggle_record = move |_| {
        if recording.get_untracked() {
            let taken = mic_handle.try_update_value(|slot| slot.take()).flatten();
            if let Some(h) = taken {
                let (wav, dur) = h.stop_and_encode();
                let b64 = base64_encode_bytes(&wav);
                let prompt = &GUIDED_VOICE_PROMPTS[active_prompt_idx.get_untracked() % GUIDED_VOICE_PROMPTS.len()];
                let cid = next_clip_id.get_untracked();
                next_clip_id.set(cid + 1);
                let label = format!("Mic: {}", prompt.title);
                staged_clips.update(|list| {
                    if list.len() < MAX_SAMPLES {
                        list.push(StagedClip {
                            id: cid,
                            label: label.clone(),
                            transcript: prompt.text.to_string(),
                            audio_wav_base64: b64.clone(),
                            duration_hint: format!("{dur:.1}s"),
                            validation: None,
                            validating: true,
                            validation_error: None,
                        });
                    }
                });
                trigger_clip_validation(cid, label, b64);
                announcer.announce_polite(&format!("Recorded {dur:.1} second voice sample"));
            }
            recording.set(false);
            rec_level.set(0.0);
        } else {
            if staged_clips.get_untracked().len() >= MAX_SAMPLES {
                mic_error.set(Some(format!("Maximum {MAX_SAMPLES} voice clips reached. Remove one before recording another.")));
                return;
            }
            mic_error.set(None);
            spawn_local(async move {
                match start_mic_capture(rec_level).await {
                    Ok(h) => {
                        mic_handle.set_value(Some(h));
                        recording.set(true);
                        rec_secs.set(0);
                        announcer.announce_polite("Recording started. Read the prompt naturally.");
                        spawn_local(async move {
                            while recording.get_untracked() {
                                TimeoutFuture::new(1000).await;
                                if recording.get_untracked() {
                                    rec_secs.update(|s| *s += 1);
                                }
                            }
                        });
                    }
                    Err(msg) => {
                        mic_error.set(Some(msg));
                        announcer.announce_polite("Microphone unavailable. Upload WAV audio files instead.");
                    }
                }
            });
        }
    };

    let on_file_upload = move |ev: leptos::ev::Event| {
        let Some(input) = ev.target().and_then(|t| t.dyn_into::<HtmlInputElement>().ok()) else {
            return;
        };
        let Some(files) = input.files() else {
            return;
        };
        let count = files.length();
        for i in 0..count {
            if staged_clips.get_untracked().len() >= MAX_SAMPLES {
                state.push_toast(format!("Max {MAX_SAMPLES} clips allowed"), ToastKind::Info);
                break;
            }
            let Some(file) = files.get(i) else {
                continue;
            };
            let fname = file.name();
            let Ok(reader) = FileReader::new() else {
                state.push_toast(format!("Could not read '{fname}'"), ToastKind::Error);
                continue;
            };
            let reader_clone = reader.clone();
            let onload = Closure::once(move |_e: ProgressEvent| {
                if let Ok(val) = reader_clone.result()
                    && let Some(data_url) = val.as_string()
                {
                    let b64 = strip_data_url_prefix(&data_url);
                    let cid = next_clip_id.get_untracked();
                    next_clip_id.set(cid + 1);
                    staged_clips.update(|list| {
                        if list.len() < MAX_SAMPLES {
                            list.push(StagedClip {
                                id: cid,
                                label: fname.clone(),
                                transcript: String::new(),
                                audio_wav_base64: b64.clone(),
                                duration_hint: "Validating…".to_string(),
                                validation: None,
                                validating: true,
                                validation_error: None,
                            });
                        }
                    });
                    trigger_clip_validation(cid, fname, b64);
                }
            });
            reader.set_onload(Some(onload.as_ref().unchecked_ref()));
            onload.forget();
            let _ = reader.read_as_data_url(&file);
        }
        input.set_value("");
    };

    let on_add_sample_to_existing = move |ev: leptos::ev::Event| {
        let Some(target_id) = add_sample_target.get_untracked() else {
            return;
        };
        let Some(input) = ev.target().and_then(|t| t.dyn_into::<HtmlInputElement>().ok()) else {
            return;
        };
        let Some(file) = input.files().and_then(|fs| fs.get(0)) else {
            return;
        };
        let fname = file.name();
        let Ok(reader) = FileReader::new() else {
            state.push_toast(format!("Could not read '{fname}'"), ToastKind::Error);
            add_sample_target.set(None);
            return;
        };
        let reader_clone = reader.clone();
        let client = state.client();
        let onload = Closure::once(move |_e: ProgressEvent| {
            if let Ok(val) = reader_clone.result()
                && let Some(data_url) = val.as_string()
            {
                let b64 = strip_data_url_prefix(&data_url);
                spawn_local(async move {
                    let sample = VoiceSampleInput {
                        label: fname,
                        audio_wav_base64: b64,
                        transcript: None,
                    };
                    match client.add_voice_sample(&target_id, &sample).await {
                        Ok(resp) => {
                            state.push_toast(
                                format!("Added sample to {} ({} clips)", resp.voice.name, resp.voice.sample_count),
                                ToastKind::Ok,
                            );
                            refresh_voices(false);
                        }
                        Err(err) => state.push_toast(format!("Failed adding sample: {err}"), ToastKind::Error),
                    }
                    add_sample_target.set(None);
                });
            }
        });
        reader.set_onload(Some(onload.as_ref().unchecked_ref()));
        onload.forget();
        let _ = reader.read_as_data_url(&file);
        input.set_value("");
    };

    let on_create_voice = move |_| {
        let name = voice_name.get_untracked().trim().to_string();
        if name.is_empty() {
            let msg = "Please enter a name for your voice (for example, 'My Reading Voice').";
            wizard_error.set(Some(msg.to_string()));
            announcer.announce_assertive(msg);
            return;
        }
        let clips = staged_clips.get_untracked();
        if clips.is_empty() {
            let msg = "Please record or upload at least one audio clip first.";
            wizard_error.set(Some(msg.to_string()));
            announcer.announce_assertive(msg);
            return;
        }
        let target = engine_target.get_untracked();
        let req = CreateClonedVoiceRequest {
            name: name.clone(),
            description: {
                let d = voice_desc.get_untracked().trim().to_string();
                if d.is_empty() { None } else { Some(d) }
            },
            language: voice_lang.get_untracked(),
            engine_target: target,
            samples: clips
                .into_iter()
                .map(|c| VoiceSampleInput {
                    label: c.label,
                    audio_wav_base64: c.audio_wav_base64,
                    transcript: if c.transcript.trim().is_empty() {
                        None
                    } else {
                        Some(c.transcript)
                    },
                })
                .collect(),
            set_as_default: set_as_default.get_untracked(),
        };
        let client = state.client();
        creating.set(true);
        wizard_error.set(None);
        spawn_local(async move {
            match client.clone_voice(&req).await {
                Ok(resp) => {
                    let vid = resp.voice.id.clone();
                    let vname = resp.voice.name.clone();
                    created_voice_id.set(Some(vid.clone()));
                    created_voice_name.set(vname.clone());
                    if let Some(first_eng) = resp.voice.supported_engines.first() {
                        preview_engine.set(first_eng.clone());
                    }
                    if req.set_as_default {
                        crate::state::save_storage(KEY_DEFAULT_VOICE_ID, &vid);
                        default_voice_id.set(vid);
                    }
                    step.set(3);
                    state.push_toast(format!("Cloned voice '{vname}' ready!"), ToastKind::Ok);
                    announcer.announce_polite(&format!("Voice {vname} created. Click Hear My Voice to audition it."));
                    refresh_voices(false);
                }
                Err(err) => {
                    let msg = format!("Could not create cloned voice: {err}");
                    wizard_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            creating.set(false);
        });
    };

    let audition_voice = move |vid: String, eng: String| {
        let client = state.client();
        let lang = voice_lang.get_untracked();
        preview_busy.set(true);
        wizard_error.set(None);
        let alive_task = alive.get_value();
        spawn_local(async move {
            let req = VoicePreviewRequestDto {
                text: Some("Hello! This is a preview of my natural neural narrator voice reading smoothly from your Calibre library.".to_string()),
                engine: Some(eng.clone()),
                language: Some(lang),
            };
            match client.preview_voice_wav(&vid, &req).await {
                Ok(wav) => {
                    if !alive_task.load(Ordering::Acquire) {
                        return;
                    }
                    match create_wav_object_url(&wav) {
                        Ok(url) => {
                            let label = format!("Voice preview ({})", engine_badge_label(&eng));
                            prev_preview_url.update_value(|slot| {
                                if let Some(old) = slot.replace(url.clone()) {
                                    revoke_object_url_safe(&old);
                                }
                            });
                            preview_audio_label.set(label.clone());
                            preview_audio_url.set(Some(url));
                            state.push_toast(format!("Ready to play: {label}"), ToastKind::Ok);
                            announcer.announce_polite(&format!("{label} ready"));
                        }
                        Err(e) => {
                            wizard_error.set(Some(e.clone()));
                            state.push_toast(e.clone(), ToastKind::Error);
                            announcer.announce_assertive(&e);
                        }
                    }
                }
                Err(err) => {
                    if !alive_task.load(Ordering::Acquire) {
                        return;
                    }
                    let msg = format!("Preview unavailable: {}", friendly_voice_error(&err));
                    wizard_error.set(Some(msg.clone()));
                    state.push_toast(msg.clone(), ToastKind::Error);
                    announcer.announce_assertive(&msg);
                }
            }
            if alive_task.load(Ordering::Acquire) {
                preview_busy.set(false);
            }
        });
    };

    let name_id = format!("{id_prefix}-voice-name");
    let desc_id = format!("{id_prefix}-voice-desc");
    let lang_id = format!("{id_prefix}-voice-lang");
    let file_id = format!("{id_prefix}-voice-files");
    let add_sample_input_id = format!("{id_prefix}-add-sample-input");
    let add_sample_input_id_sv = StoredValue::new(add_sample_input_id.clone());

    view! {
        <div class="voice-wizard stack">
            <div class="panel-header" style="margin-bottom:0;flex-wrap:wrap;gap:8px;">
                <div>
                    <h3 class="heading-with-tip" style="margin:0;font-size:1.05rem;">
                        <span>"Clone Your Own Voice"</span>
                        <HelpTip
                            term="Voice Cloning"
                            detail="Record 1–3 short clips or upload audio files. Multiple clips are gently combined into one natural-sounding narrator voice."
                        />
                    </h3>
                    <p class="subtle" style="margin:2px 0 0;">
                        "Never sounds robotic! Record 1–3 short warm clips or upload audio files to create your personal narrator."
                    </p>
                </div>
                <div
                    class="wizard-steps"
                    role="tablist"
                    aria-label="Voice cloning steps"
                    on:keydown=move |ev: web_sys::KeyboardEvent| {
                        let key = ev.key();
                        if matches!(key.as_str(), "ArrowLeft" | "ArrowRight" | "Home" | "End") {
                            ev.prevent_default();
                            let curr = step.get_untracked();
                            let next = match key.as_str() {
                                "ArrowLeft" => if curr <= 1 { 3 } else { curr - 1 },
                                "ArrowRight" => if curr >= 3 { 1 } else { curr + 1 },
                                "Home" => 1,
                                _ => 3,
                            };
                            step.set(next);
                            focus_element_by_id(&format!("{id_prefix}-step-tab-{next}"));
                        }
                    }
                >
                    {[
                        (1u8, "1. Record / Upload"),
                        (2u8, "2. Choose Engine"),
                        (3u8, "3. Audition"),
                    ].into_iter().map(|(s, lbl)| {
                        let tab_id = format!("{id_prefix}-step-tab-{s}");
                        view! {
                            <button
                                id=tab_id
                                type="button"
                                role="tab"
                                class=move || if step.get() == s { "chip active" } else { "chip" }
                                aria-selected=move || (step.get() == s).to_string()
                                tabindex=move || if step.get() == s { "0" } else { "-1" }
                                on:click=move |_| step.set(s)
                            >{lbl}</button>
                        }
                    }).collect_view()}
                </div>
            </div>

            <div class="simple-hint">
                "Speak in a quiet room at your comfortable reading pace. Adding two or three short clips helps your narrator sound warm and natural."
            </div>

            <Show when=move || wizard_error.get().is_some()>
                <div class="banner banner-error" role="alert">
                    {move || wizard_error.get().unwrap_or_default()}
                </div>
            </Show>

            // Visible audition bar so playback works even when WebKitGTK blocks autoplay.
            <Show when=move || preview_audio_url.get().is_some()>
                <div class="card stack" style="padding:10px 12px;background:var(--bg-elev);gap:6px;">
                    <div class="row-between" style="gap:8px;flex-wrap:wrap;align-items:center;">
                        <strong style="font-size:0.88rem;">
                            {move || preview_audio_label.get()}
                        </strong>
                        <button
                            type="button"
                            class="btn btn-ghost btn-sm"
                            aria-label="Dismiss voice preview player"
                            on:click=move |_| clear_preview_audio()
                        >"×"</button>
                    </div>
                    <audio
                        node_ref=preview_audio_ref
                        class="preview-audio"
                        style="width:100%;"
                        controls=true
                        autoplay=true
                        src=move || preview_audio_url.get().unwrap_or_default()
                    />
                </div>
            </Show>

            // Hidden input for "Add Sample" action on existing voices
            <input
                id=add_sample_input_id.clone()
                type="file"
                accept="audio/*,.wav"
                style="display:none;"
                on:change=on_add_sample_to_existing
            />

            // ---- STEP 1: Record or Upload ----
            <Show when=move || step.get() == 1>
                <div class="wizard-panel stack">
                    <div class="form-grid-2">
                        <div class="field">
                            <label for=name_id.clone()>"Voice Name"</label>
                            <input
                                id=name_id.clone()
                                class="input"
                                type="text"
                                placeholder="e.g. My Warm Narrator"
                                prop:value=voice_name
                                on:input=move |ev| voice_name.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field">
                            <label for=lang_id.clone()>"Primary Language"</label>
                            <input
                                id=lang_id.clone()
                                class="input"
                                type="text"
                                prop:value=voice_lang
                                on:input=move |ev| voice_lang.set(event_target_value(&ev))
                            />
                        </div>
                    </div>

                    <div class="field">
                        <label for=desc_id.clone()>"Style Note (optional)"</label>
                        <input
                            id=desc_id.clone()
                            class="input"
                            type="text"
                            placeholder="e.g. Calm evening fiction voice"
                            prop:value=voice_desc
                            on:input=move |ev| voice_desc.set(event_target_value(&ev))
                        />
                    </div>

                    <div class="card" style="padding:12px;background:var(--bg-elev);">
                        <div class="row-between" style="flex-wrap:wrap;gap:8px;margin-bottom:8px;">
                            <strong style="font-size:0.9rem;">"Guided Reading Prompts (pick one & read naturally)"</strong>
                            <div class="chip-row">
                                {GUIDED_VOICE_PROMPTS.iter().enumerate().map(|(i, p)| view! {
                                    <button
                                        type="button"
                                        class=move || if active_prompt_idx.get() == i { "chip active" } else { "chip" }
                                        on:click=move |_| active_prompt_idx.set(i)
                                    >
                                        {format!("{} (~{}s)", p.title, p.approx_secs)}
                                    </button>
                                }).collect_view()}
                            </div>
                        </div>
                        <blockquote class="guided-prompt-quote">
                            {move || GUIDED_VOICE_PROMPTS[active_prompt_idx.get() % GUIDED_VOICE_PROMPTS.len()].text}
                        </blockquote>
                        <div class="row" style="gap:10px;align-items:center;flex-wrap:wrap;margin-top:10px;">
                            <button
                                type="button"
                                class=move || if recording.get() { "btn btn-danger btn-sm" } else { "btn btn-primary btn-sm" }
                                on:click=on_toggle_record
                            >
                                {move || if recording.get() {
                                    format!("■ Stop Recording ({}s)", rec_secs.get())
                                } else {
                                    "● Record with Microphone".to_string()
                                }}
                            </button>
                            <Show when=move || recording.get()>
                                <div class="level-meter" role="meter" aria-label="Microphone level" aria-valuemin="0" aria-valuemax="100" aria-valuenow=move || format!("{:.0}", rec_level.get() * 100.0)>
                                    <div class="level-meter-fill" style=move || format!("width:{:.0}%", rec_level.get() * 100.0)></div>
                                </div>
                            </Show>
                            <label for=file_id.clone() class="btn btn-sm" style="cursor:pointer;">
                                "↑ Upload Audio Clips (1–8 WAV)"
                            </label>
                            <input
                                id=file_id.clone()
                                type="file"
                                accept="audio/*,.wav"
                                multiple=true
                                style="display:none;"
                                on:change=on_file_upload
                            />
                        </div>
                        <Show when=move || mic_error.get().is_some()>
                            <p class="subtle" role="status" style="color:var(--warn);margin:8px 0 0;">
                                {move || mic_error.get().unwrap_or_default()}
                            </p>
                        </Show>
                    </div>

                    <Show when=move || !staged_clips.get().is_empty()>
                        <div class="stack" style="gap:6px;">
                            <div class="row-between" style="flex-wrap:wrap;gap:6px;">
                                <strong style="font-size:0.86rem;">
                                    {move || format!("Staged Clips ({}/{MAX_SAMPLES})", staged_clips.get().len())}
                                </strong>
                                {move || {
                                    let clips = staged_clips.get();
                                    let sum_s: f32 = clips
                                        .iter()
                                        .filter_map(|c| c.validation.as_ref().map(|v| v.omnivoice.duration_s))
                                        .sum();
                                    let gaps_s = clips.len().saturating_sub(1) as f32 * (DEFAULT_CLONE_GAP_MS as f32 / 1000.0);
                                    let total_est = sum_s + gaps_s;
                                    let (cls, txt) = if total_est == 0.0 {
                                        ("badge badge-info", format!("Composite gap: {DEFAULT_CLONE_GAP_MS} ms · Target ≤ {VOICEBOX_RECOMMENDED_COMPOSITE_SECS:.0} s"))
                                    } else if total_est <= VOICEBOX_RECOMMENDED_COMPOSITE_SECS {
                                        ("badge badge-ok", format!("Composite {total_est:.2} s / {VOICEBOX_RECOMMENDED_COMPOSITE_SECS:.0} s headroom ✓"))
                                    } else if total_est <= VOICEBOX_MAX_COMPOSITE_SECS {
                                        ("badge badge-warn", format!("Composite {total_est:.2} s (> {VOICEBOX_RECOMMENDED_COMPOSITE_SECS:.0} s, ≤ {VOICEBOX_MAX_COMPOSITE_SECS:.0} s cap)"))
                                    } else {
                                        ("badge badge-danger", format!("Composite {total_est:.2} s exceeds {VOICEBOX_MAX_COMPOSITE_SECS:.0} s max!"))
                                    };
                                    view! {
                                        <span class=cls aria-label="Composite duration compliance">{txt}</span>
                                    }
                                }}
                            </div>
                            <For
                                each=move || staged_clips.get()
                                key=|c| (
                                    c.id,
                                    c.validating,
                                    c.validation.as_ref().map(|v| (v.omnivoice_optimal, v.voicebox_optimal, v.overall_valid)),
                                )
                                children=move |clip| {
                                    let cid = clip.id;
                                    let transcript_val = clip.transcript.clone();
                                    let transcript_id = format!("{id_prefix}-clip-transcript-{cid}");
                                    let ov_badge = match (&clip.validation, clip.validating) {
                                        (_, true) => ("badge badge-info", "OmniVoice 3–10 s: checking…".to_string()),
                                        (Some(v), false) if v.omnivoice_optimal => (
                                            "badge badge-ok",
                                            format!("OmniVoice {:.2}s ✓ (3–10 s)", v.omnivoice.duration_s),
                                        ),
                                        (Some(v), false) if v.omnivoice_valid => (
                                            "badge badge-warn",
                                            format!("OmniVoice {:.2}s (warn: outside 3–10 s)", v.omnivoice.duration_s),
                                        ),
                                        (Some(v), false) => (
                                            "badge badge-danger",
                                            format!("OmniVoice FAIL ({} err)", v.omnivoice.errors.len()),
                                        ),
                                        (None, false) => ("badge badge-neutral", "OmniVoice 3–10 s: pending".to_string()),
                                    };
                                    let vb_badge = match &clip.validation {
                                        Some(v) if v.voicebox_optimal => (
                                            "badge badge-ok",
                                            format!("Voicebox {:.1} dBFS · 200 ms/fade ✓", v.voicebox.peak_dbfs),
                                        ),
                                        Some(v) if v.voicebox_valid => (
                                            "badge badge-warn",
                                            format!("Voicebox {:.1} dBFS ({} warn)", v.voicebox.peak_dbfs, v.voicebox.warnings.len()),
                                        ),
                                        Some(v) => (
                                            "badge badge-danger",
                                            format!("Voicebox FAIL ({} err)", v.voicebox.errors.len()),
                                        ),
                                        None => ("badge badge-neutral", "Voicebox ≤30 s · −1 dBFS".to_string()),
                                    };
                                    let issue_text = clip.validation.as_ref().and_then(|v| {
                                        let mut msgs = Vec::new();
                                        msgs.extend(v.omnivoice.errors.iter().cloned());
                                        msgs.extend(v.omnivoice.warnings.iter().cloned());
                                        msgs.extend(v.voicebox.errors.iter().cloned());
                                        if msgs.is_empty() { None } else { Some(msgs.join(" · ")) }
                                    }).or_else(|| clip.validation_error.clone());
                                    view! {
                                        <div class="clip-row">
                                            <div class="row-between" style="gap:8px;flex-wrap:wrap;">
                                                <span style="font-weight:600;font-size:0.84rem;">{clip.label}</span>
                                                <div class="row" style="gap:6px;flex-wrap:wrap;">
                                                    <span class=format!("{} advanced-only-inline", ov_badge.0)>{ov_badge.1}</span>
                                                    <span class=format!("{} advanced-only-inline", vb_badge.0)>{vb_badge.1}</span>
                                                    <span class="badge badge-info">{clip.duration_hint}</span>
                                                    <button
                                                        type="button"
                                                        class="btn btn-ghost btn-sm"
                                                        aria-label="Remove clip"
                                                        on:click=move |_| staged_clips.update(|l| l.retain(|c| c.id != cid))
                                                    >"×"</button>
                                                </div>
                                            </div>
                                            {issue_text.map(|msg| view! {
                                                <div class="subtle" role="status" style="font-size:0.78rem;color:var(--warn);">
                                                    {msg}
                                                </div>
                                            })}
                                            <label for=transcript_id.clone() class="sr-only">"Optional transcript for clip"</label>
                                            <input
                                                id=transcript_id
                                                class="input input-sm"
                                                type="text"
                                                aria-label="Optional transcript for clip"
                                                placeholder="Optional transcript (helps pronunciation accuracy)"
                                                prop:value=transcript_val
                                                on:input=move |ev| {
                                                    let v = event_target_value(&ev);
                                                    staged_clips.update(|l| {
                                                        if let Some(c) = l.iter_mut().find(|c| c.id == cid) {
                                                            c.transcript = v;
                                                        }
                                                    });
                                                }
                                            />
                                        </div>
                                    }
                                }
                            />
                        </div>
                    </Show>

                    <div class="row-between">
                        <span class="subtle">{move || format!("{} clip(s) ready", staged_clips.get().len())}</span>
                        <button type="button" class="btn btn-primary btn-sm" on:click=move |_| step.set(2)>
                            "Next: Choose Engine →"
                        </button>
                    </div>
                </div>
            </Show>

            // ---- STEP 2: Choose Natural Neural Engine ----
            <Show when=move || step.get() == 2>
                <div class="wizard-panel stack">
                    <div class="row" style="gap:6px;align-items:center;">
                        <strong style="font-size:0.95rem;">"Choose Natural Neural Engine"</strong>
                        <HelpTip term="Zero-Shot Cloning" />
                    </div>
                    <p class="subtle" style="margin:0;">
                        "Never sounds robotic! Pick both engines for maximum flexibility across expressive drama and fast read-aloud."
                    </p>
                    <div class="engine-grid">
                        {[
                            (CloneEngineTarget::Both, "Both OmniVoice + Qwen3-TTS (Recommended)", "Works everywhere: warm multi-speaker drama and crisp read-aloud."),
                            (CloneEngineTarget::OmniVoice, "OmniVoice", "Rich expressive range, supports Design persona composites (CC-BY-NC)."),
                            (CloneEngineTarget::Qwen3Tts1_7B, "Qwen3-TTS 1.7B (Apache-2.0)", "High-fidelity multilingual narration with commercial-friendly license."),
                            (CloneEngineTarget::Qwen3Tts0_6B, "Qwen3-TTS 0.6B (Fast)", "Lowest latency and VRAM usage for quick previews and laptops."),
                        ].into_iter().map(|(target, title, desc)| view! {
                            <button
                                type="button"
                                class=move || if engine_target.get() == target { "engine-card active" } else { "engine-card" }
                                aria-pressed=move || (engine_target.get() == target).to_string()
                                on:click=move |_| engine_target.set(target)
                            >
                                <strong>{title}</strong>
                                <span class="subtle">{desc}</span>
                            </button>
                        }).collect_view()}
                    </div>

                    <label class="row" style="gap:8px;cursor:pointer;">
                        <input
                            type="checkbox"
                            prop:checked=set_as_default
                            on:change=move |ev| set_as_default.set(event_target_checked(&ev))
                        />
                        <span>"Set this voice as my default narrator for Read-Aloud and new audiobooks"</span>
                    </label>

                    <div class="row-between">
                        <button type="button" class="btn btn-sm" on:click=move |_| step.set(1)>"← Back"</button>
                        <button
                            type="button"
                            class="btn btn-primary btn-sm"
                            disabled=creating
                            on:click=on_create_voice
                        >
                            {move || if creating.get() { "Building Composite Voice…" } else { "Create My Cloned Voice" }}
                        </button>
                    </div>
                </div>
            </Show>

            // ---- STEP 3: Audition & Set as Default ----
            <Show when=move || step.get() == 3>
                <div class="wizard-panel stack">
                    <div class="card" style="padding:14px;background:var(--bg-elev);">
                        <Show
                            when=move || created_voice_id.get().is_some()
                            fallback=move || view! {
                                <p class="muted" style="margin:0;">
                                    "Audition any voice from your list below, or create a new clone in Step 1."
                                </p>
                            }
                        >
                            <div class="stack">
                                <strong>{move || format!("Ready to audition: {}", created_voice_name.get())}</strong>
                                <div class="row" style="gap:8px;flex-wrap:wrap;">
                                    <button
                                        type="button"
                                        class="btn btn-primary btn-sm"
                                        disabled=preview_busy
                                        on:click=move |_| {
                                            if let Some(vid) = created_voice_id.get_untracked() {
                                                audition_voice(vid, preview_engine.get_untracked());
                                            } else {
                                                let msg = "Create a cloned voice first before auditioning.";
                                                wizard_error.set(Some(msg.to_string()));
                                                state.push_toast(msg, ToastKind::Error);
                                            }
                                        }
                                    >
                                        {move || if preview_busy.get() { "Synthesizing…" } else { "🔊 Hear My Voice" }}
                                    </button>
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        on:click=move |_| {
                                            if let Some(vid) = created_voice_id.get_untracked() {
                                                persist_default_voice(vid, "Set as your default narrator!");
                                            } else {
                                                state.push_toast("No cloned voice selected yet.", ToastKind::Error);
                                            }
                                        }
                                    >
                                        "★ Set as My Default Narrator"
                                    </button>
                                </div>
                            </div>
                        </Show>
                    </div>
                    <div class="row-between">
                        <button type="button" class="btn btn-sm" on:click=move |_| step.set(1)>"+ Clone Another Voice"</button>
                        <button type="button" class="btn btn-sm" disabled=move || loading_voices.get() on:click=move |_| refresh_voices(true)>
                            {move || if loading_voices.get() { "Refreshing…" } else { "↻ Refresh Voices" }}
                        </button>
                    </div>
                </div>
            </Show>

            // ---- Active Voices & Design Personas ----
            <hr class="divider" />
            <div class="stack" style="gap:8px;">
                <div class="row-between">
                    <strong class="heading-with-tip" style="font-size:0.92rem;">
                        <span>{if include_design_personas { "Your Voices & Design Personas" } else { "Your Cloned Voices" }}</span>
                        {include_design_personas.then(|| view! { <HelpTip term="Design Voice" /> })}
                    </strong>
                    <button type="button" class="btn btn-ghost btn-sm" disabled=move || loading_voices.get() on:click=move |_| refresh_voices(true)>
                        {move || if loading_voices.get() { "Refreshing…" } else { "↻ Refresh" }}
                    </button>
                </div>
                <Show when=move || voices_error.get().is_some()>
                    <div class="banner banner-warn row-between" role="status" style="gap:8px;flex-wrap:wrap;">
                        <span>{move || voices_error.get().unwrap_or_default()}</span>
                        <button type="button" class="btn btn-sm" on:click=move |_| refresh_voices(true)>"Retry"</button>
                    </div>
                </Show>
                <Show
                    when=move || {
                        voices.get().iter().any(|v| {
                            let is_builtin = v.id.starts_with("design-") || v.id == "aha-default";
                            include_design_personas || !is_builtin
                        })
                    }
                    fallback=move || view! {
                        <p class="subtle" style="margin:0;">
                            {if include_design_personas {
                                "Connect to your library server to load built-in reading voices and your personal cloned voices."
                            } else {
                                "No personal cloned voices saved yet. Record or upload clips above to add one."
                            }}
                        </p>
                    }
                >
                    <div class="voice-list">
                        <For
                            each=move || {
                                voices
                                    .get()
                                    .into_iter()
                                    .filter(|v| {
                                        let is_builtin = v.id.starts_with("design-") || v.id == "aha-default";
                                        include_design_personas || !is_builtin
                                    })
                                    .collect::<Vec<_>>()
                            }
                            key=|v| v.id.clone()
                            children=move |v| {
                                let vid = v.id.clone();
                                let vid_aud = v.id.clone();
                                let vid_def = v.id.clone();
                                let vid_add = v.id.clone();
                                let vid_del = v.id.clone();
                                let first_eng = v.supported_engines.first().cloned().unwrap_or_else(|| v.engine.clone());
                                let engines = if v.supported_engines.is_empty() {
                                    vec![v.engine.clone()]
                                } else {
                                    v.supported_engines.clone()
                                };
                                let is_builtin = v.id.starts_with("design-") || v.id == "aha-default";
                                let add_input_ref_id = add_sample_input_id_sv.get_value();
                                view! {
                                    <div class="voice-item-row">
                                        <div class="stack" style="gap:3px;min-width:0;">
                                            <div class="row" style="gap:6px;flex-wrap:wrap;">
                                                <strong>{v.name.clone()}</strong>
                                                <Show when=move || default_voice_id.get() == vid>
                                                    <span class="badge badge-ok">"Default"</span>
                                                </Show>
                                                {engines.into_iter().map(|e| view! {
                                                    <span class="badge badge-info">{engine_badge_label(&e)}</span>
                                                }).collect_view()}
                                            </div>
                                        </div>
                                        <div class="row" style="gap:4px;flex-wrap:wrap;">
                                            <button
                                                type="button"
                                                class="btn btn-sm"
                                                disabled=preview_busy
                                                on:click=move |_| audition_voice(vid_aud.clone(), first_eng.clone())
                                            >"🔊 Preview"</button>
                                            <button
                                                type="button"
                                                class="btn btn-sm"
                                                on:click=move |_| {
                                                    persist_default_voice(vid_def.clone(), "Default narrator updated");
                                                }
                                            >"Use"</button>
                                            {(!is_builtin).then(|| view! {
                                                <button
                                                    type="button"
                                                    class="btn btn-sm"
                                                    on:click=move |_| {
                                                        add_sample_target.set(Some(vid_add.clone()));
                                                        if let Some(el) = web_sys::window()
                                                            .and_then(|w| w.document())
                                                            .and_then(|d| d.get_element_by_id(&add_input_ref_id))
                                                            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
                                                        {
                                                            el.click();
                                                        } else {
                                                            add_sample_target.set(None);
                                                            state.push_toast(
                                                                "Could not open file picker for voice sample.",
                                                                ToastKind::Error,
                                                            );
                                                        }
                                                    }
                                                >"+ Sample"</button>
                                            })}
                                            {(!is_builtin).then(|| view! {
                                                <button
                                                    type="button"
                                                    class="btn btn-danger btn-sm"
                                                    on:click=move |_| {
                                                        let client = state.client();
                                                        let id_rm = vid_del.clone();
                                                        spawn_local(async move {
                                                            match client.delete_voice(&id_rm).await {
                                                                Ok(_) => {
                                                                    state.push_toast("Deleted cloned voice", ToastKind::Info);
                                                                    refresh_voices(false);
                                                                }
                                                                Err(e) => state.push_toast(format!("Delete failed: {e}"), ToastKind::Error),
                                                            }
                                                        });
                                                    }
                                                >"Delete"</button>
                                            })}
                                        </div>
                                    </div>
                                }
                            }
                        />
                    </div>
                </Show>
            </div>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Wave 21 (M25.2 / DAB-1103): Multi-Clip Persona Picker & Compliance Badges
// ---------------------------------------------------------------------------

#[component]
pub fn VoicePersonaPicker(
    selected_persona: RwSignal<String>,
) -> impl IntoView {
    let state = expect_context::<AppState>();
    let announcer = expect_context::<LiveAnnouncer>();
    let a11y_prefs = expect_context::<RwSignal<A11yPreferences>>();
    let is_simple = move || a11y_prefs.get().simple_mode;
    let bundle = RwSignal::new(None::<DesignPersonasResponseDto>);
    let personas = RwSignal::new(default_fallback_personas());
    let loading = RwSignal::new(false);
    let load_error = RwSignal::new(None::<String>);

    let refresh_personas = move |announce_result: bool| {
        let client = state.client();
        loading.set(true);
        load_error.set(None);
        spawn_local(async move {
            match fetch_design_personas(&client).await {
                Ok(resp) => {
                    let count = resp.personas.len();
                    if !resp.personas.is_empty() {
                        personas.set(dedup_personas(resp.personas.clone()));
                    }
                    bundle.set(Some(resp));
                    if announce_result {
                        let msg = format!("Voice personas refreshed ({count})");
                        state.push_toast(msg.clone(), ToastKind::Ok);
                        announcer.announce_polite(&msg);
                    } else {
                        announcer.announce_polite("Voice personas refreshed");
                    }
                }
                Err(err) => {
                    let msg = friendly_voice_error(&err);
                    load_error.set(Some(msg.clone()));
                    if announce_result {
                        state.push_toast(msg.clone(), ToastKind::Error);
                    }
                    announcer.announce_assertive(&msg);
                }
            }
            loading.set(false);
        });
    };

    Effect::new(move |_| {
        refresh_personas(false);
    });

    view! {
        <div class="stack" style="gap:12px;">
            <div class="panel-header" style="margin-bottom:0;flex-wrap:wrap;gap:8px;">
                <div>
                    <h2 class="panel-title heading-with-tip">
                        <span>"Multi-Clip Persona Picker"</span>
                        <HelpTip term="Design Voice" />
                    </h2>
                    <span class="subtle advanced-only-inline">
                        {move || match bundle.get() {
                            Some(b) if b.bundle_available => format!(
                                "Bundle loaded: {} ({}) · OmniVoice {:.0}–{:.0} s clips · Voicebox ≤ {:.0} s headroom / {:.0} s cap · {} ms gap",
                                b.display_name,
                                b.license.unwrap_or_else(|| "CC-BY-NC-4.0".to_string()),
                                b.omnivoice_min_clip_secs,
                                b.omnivoice_max_clip_secs,
                                b.recommended_composite_secs,
                                b.max_composite_secs,
                                b.composite_gap_ms,
                            ),
                            _ => format!(
                                "OmniVoice {:.0}–{:.0} s clips · Voicebox ≤ {:.0} s recommended ({:.0} s max), −1 dBFS peak, {DEFAULT_CLONE_GAP_MS} ms gap & {VOICEBOX_DEFAULT_FADE_MS:.0} ms cosine fade",
                                OMNIVOICE_MIN_CLIP_SECS,
                                OMNIVOICE_MAX_CLIP_SECS,
                                VOICEBOX_RECOMMENDED_COMPOSITE_SECS,
                                VOICEBOX_MAX_COMPOSITE_SECS,
                            ),
                        }}
                    </span>
                </div>
                <button
                    type="button"
                    class="btn btn-sm"
                    disabled=move || loading.get()
                    on:click=move |_| refresh_personas(true)
                >
                    {move || if loading.get() { "Loading…" } else { "↻ Refresh Personas" }}
                </button>
            </div>

            <p class="simple-hint">
                "Choose a built-in reading voice below. Each voice is blended from several short spoken clips so it sounds expressive and clear."
            </p>

            <Show when=move || load_error.get().is_some()>
                <div class="banner banner-warn row-between" role="status" style="gap:8px;flex-wrap:wrap;">
                    <span>{move || load_error.get().unwrap_or_default()}</span>
                    <button type="button" class="btn btn-sm" on:click=move |_| refresh_personas(true)>"Retry"</button>
                </div>
            </Show>

            // Persona tabs with ArrowLeft/ArrowRight roving focus
            <div
                class="chip-row"
                role="tablist"
                aria-label="Voice personas"
                on:keydown=move |ev: web_sys::KeyboardEvent| {
                    let key = ev.key();
                    if matches!(key.as_str(), "ArrowLeft" | "ArrowRight" | "Home" | "End") {
                        let list = personas.get_untracked();
                        if list.is_empty() {
                            return;
                        }
                        ev.prevent_default();
                        let curr_key = selected_persona.get_untracked();
                        let curr_idx = list.iter().position(|p| p.key == curr_key).unwrap_or(0);
                        let next_idx = match key.as_str() {
                            "ArrowLeft" => if curr_idx == 0 { list.len() - 1 } else { curr_idx - 1 },
                            "ArrowRight" => (curr_idx + 1) % list.len(),
                            "Home" => 0,
                            _ => list.len() - 1,
                        };
                        let next_key = list[next_idx].key.clone();
                        let next_name = list[next_idx].display_name.clone();
                        selected_persona.set(next_key.clone());
                        announcer.announce_polite(&format!("Selected voice persona {next_name}"));
                        focus_element_by_id(&format!("persona-tab-{next_key}"));
                    }
                }
            >
                <For
                    each=move || personas.get()
                    key=|p| p.key.clone()
                    children=move |p| {
                        let key = p.key.clone();
                        let key_sel = key.clone();
                        let key_aria = key.clone();
                        let key_tab = key.clone();
                        let key_id = format!("persona-tab-{key}");
                        let key_disp = p.display_name.clone();
                        let label_key = key.clone();
                        let tab_label = move || {
                            let info = personas.with(|list| {
                                list.iter()
                                    .find(|x| x.key == label_key)
                                    .map(|x| (x.clip_count, x.composite_duration_s.is_some(), x.display_name.clone()))
                            });
                            let (count, has_composite, disp) = info.unwrap_or((0, false, key_disp.clone()));
                            let total_other_clips = personas.with(|list| {
                                list.iter()
                                    .filter(|x| x.key != "composite")
                                    .map(|x| x.clip_count)
                                    .sum::<usize>()
                            });
                            match label_key.as_str() {
                                "composite" if count > 0 => format!("Composite ({count})"),
                                "composite" if has_composite || total_other_clips > 0 => "Composite (Combined)".to_string(),
                                "composite" => "Composite".to_string(),
                                "aha" if count > 0 => format!("Aha ({count})"),
                                "aha" => "Aha".to_string(),
                                "remielle" if count > 0 => format!("Remielle ({count})"),
                                "remielle" => "Remielle".to_string(),
                                "furina" if count > 0 => format!("Furina ({count})"),
                                "furina" => "Furina".to_string(),
                                _ if count > 0 => format!("{disp} ({count})"),
                                _ => disp,
                            }
                        };
                        view! {
                            <button
                                id=key_id
                                type="button"
                                role="tab"
                                aria-controls="persona-tabpanel"
                                class=move || if selected_persona.get() == key { "chip active" } else { "chip" }
                                aria-selected=move || (selected_persona.get() == key_aria).to_string()
                                tabindex=move || if selected_persona.get() == key_tab { "0" } else { "-1" }
                                on:click=move |_| {
                                    selected_persona.set(key_sel.clone());
                                    announcer.announce_polite(&format!("Selected voice persona {key_sel}"));
                                }
                            >
                                {tab_label}
                            </button>
                        }
                    }
                />
            </div>

            // Selected persona details & compliance badges
            {move || {
                let current_key = selected_persona.get();
                let all_personas = personas.get();
                let Some(p) = all_personas
                    .iter()
                    .find(|x| x.key == current_key)
                    .or_else(|| all_personas.first())
                    .cloned()
                else {
                    return view! { <div /> }.into_any();
                };
                let other_personas_loaded = all_personas
                    .iter()
                    .any(|x| x.key != "composite" && x.clip_count > 0);
                let bundle_is_loaded = bundle.get().is_some_and(|b| b.bundle_available);
                let active_tab_id = format!("persona-tab-{}", p.key);

                let dur_badge = match p.composite_duration_s {
                    Some(d) if p.voicebox_headroom_ok => (
                        "badge badge-ok",
                        format!("Composite {d:.2} s / 28.0 s ✓"),
                    ),
                    Some(d) if p.voicebox_max_ok => (
                        "badge badge-warn",
                        format!("Composite {d:.2} s (above 28 s headroom, ≤ 30 s)"),
                    ),
                    Some(d) => (
                        "badge badge-danger",
                        format!("Composite {d:.2} s EXCEEDS 30 s cap"),
                    ),
                    None if p.key == "composite" && (other_personas_loaded || bundle_is_loaded) => (
                        "badge badge-ok",
                        "Combined reference ready".to_string(),
                    ),
                    None => (
                        "badge badge-info",
                        "Duration loads when server is connected".to_string(),
                    ),
                };

                let clip_rows = p.clips.clone();
                let is_composite = p.key == "composite";
                view! {
                    <div
                        id="persona-tabpanel"
                        role="tabpanel"
                        aria-labelledby=active_tab_id
                        class="card stack"
                        style="padding:12px;background:var(--bg-elev);gap:10px;"
                    >
                        <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                            <div class="row" style="gap:8px;flex-wrap:wrap;align-items:center;">
                                <strong style="font-size:0.98rem;">{p.display_name}</strong>
                                <span class="mono subtle advanced-only-inline">{p.voice_id}</span>
                            </div>
                            <div class="row" style="gap:6px;flex-wrap:wrap;">
                                <span class=dur_badge.0>{dur_badge.1}</span>
                                <span class="badge badge-info advanced-only-inline">{format!("Gap {} ms · −1 dBFS · Cosine fade", p.composite_gap_ms)}</span>
                                <span class="badge badge-ok advanced-only-inline">"OmniVoice 3–10 s"</span>
                            </div>
                        </div>

                        {p.composite_transcript.clone().map(|t| view! {
                            <p class="subtle" style="margin:0;font-size:0.84rem;">
                                <strong>"Sample line: "</strong>{t}
                            </p>
                        })}

                        <Show
                            when=move || !clip_rows.is_empty()
                            fallback=move || view! {
                                <p class="subtle" style="margin:0;">
                                    {if is_composite && (other_personas_loaded || bundle_is_loaded) {
                                        "This blended voice combines clips from the loaded personas (Aha, Remielle, and Furina) so it stays under the recommended length."
                                    } else if bundle_is_loaded {
                                        "Voice bundle is connected; select another persona tab to inspect individual sample clips."
                                    } else {
                                        "Connect to your library server to view individual recording clips and transcripts."
                                    }}
                                </p>
                            }
                        >
                            <details class="advanced-only" open=move || !is_simple()>
                                <summary class="advanced-only-summary">"Show recording clips and checksums"</summary>
                                <div class="book-table-wrap">
                                    <table class="table">
                                        <thead>
                                            <tr>
                                                <th>"Clip"</th>
                                                <th>"Duration"</th>
                                                <th>"Length Check"</th>
                                                <th>"Transcript"</th>
                                                <th class="advanced-only-inline">"SHA-256"</th>
                                            </tr>
                                        </thead>
                                        <tbody>
                                            {p.clips.iter().cloned().map(|c| {
                                                let dur_txt = c.duration_s.map(|d| format!("{d:.2} s")).unwrap_or_else(|| "—".to_string());
                                                let (ov_cls, ov_lbl) = if c.duration_s.is_none() {
                                                    ("badge badge-neutral", "Unknown")
                                                } else if c.omnivoice_range_ok {
                                                    ("badge badge-ok", "Good length")
                                                } else {
                                                    ("badge badge-warn", "Outside range")
                                                };
                                                let sha_short = c.sha256.as_deref().map(|s| s.chars().take(12).collect::<String>()).unwrap_or_else(|| "—".to_string());
                                                view! {
                                                    <tr>
                                                        <td>
                                                            <div class="mono" style="font-weight:600;">{c.label}</div>
                                                            <div class="subtle mono advanced-only-inline" style="font-size:0.75rem;">{c.path}</div>
                                                        </td>
                                                        <td class="mono">{dur_txt}</td>
                                                        <td><span class=ov_cls>{ov_lbl}</span></td>
                                                        <td class="subtle" style="max-width:340px;">{c.transcript}</td>
                                                        <td class="mono subtle advanced-only-inline">{sha_short}</td>
                                                    </tr>
                                                }
                                            }).collect_view()}
                                        </tbody>
                                    </table>
                                </div>
                            </details>
                        </Show>
                    </div>
                }.into_any()
            }}
        </div>
    }
}

// ---------------------------------------------------------------------------
// Wave 21 (M25.2 / DAB-1103): Cross-Model Voice Judge Scorecard Panel
// ---------------------------------------------------------------------------

#[component]
pub fn VoiceJudgePanel(
    selected_persona: RwSignal<String>,
) -> impl IntoView {
    let state = expect_context::<AppState>();
    let announcer = expect_context::<LiveAnnouncer>();
    let a11y_prefs = expect_context::<RwSignal<A11yPreferences>>();
    let is_simple = move || a11y_prefs.get().simple_mode;

    let sample_id = RwSignal::new("eval_furina_01".to_string());
    let engine = RwSignal::new("omnivoice".to_string());
    let synthesis_model = RwSignal::new("k2-fsa/OmniVoice".to_string());
    let target_text = RwSignal::new("The stars are already singing for us tonight.".to_string());
    let ref_transcript = RwSignal::new("Parties are a must for the well-mannered.".to_string());
    let instruct_prompt = RwSignal::new("warm, expressive, crisp narration".to_string());
    let use_ollama = RwSignal::new(false);

    // Primary acoustic telemetry fields
    let sim = RwSignal::new("0.926".to_string());
    let wer = RwSignal::new("0.000".to_string());
    let f0_mean_delta = RwSignal::new("8.4".to_string());
    let f0_std_delta = RwSignal::new("5.1".to_string());
    let rate_delta = RwSignal::new("0.03".to_string());
    let pause_delta = RwSignal::new("0.02".to_string());
    let lufs = RwSignal::new("-16.8".to_string());
    let peak_dbfs = RwSignal::new("-1.0".to_string());
    let clipped_samples = RwSignal::new("0".to_string());
    let duration_s = RwSignal::new("24.63".to_string());
    let utmos = RwSignal::new("4.35".to_string());

    // Blind A/B comparison toggle & fields
    let include_blind_ab = RwSignal::new(true);
    let cand_a_label = RwSignal::new("OmniVoice Composite (≤ 28s)".to_string());
    let cand_b_label = RwSignal::new("Aha Single Short Clip".to_string());
    let cand_b_sim = RwSignal::new("0.778".to_string());
    let cand_b_wer = RwSignal::new("0.045".to_string());
    let cand_b_lufs = RwSignal::new("-24.5".to_string());
    let cand_b_peak = RwSignal::new("-1.0".to_string());
    let cand_b_dur = RwSignal::new("7.99".to_string());

    let judging = RwSignal::new(false);
    let judge_error = RwSignal::new(None::<String>);
    let judge_result = RwSignal::new(None::<StudioVoiceJudgeResponseDto>);

    let apply_preset = move |persona: &str, sid: &str, s_sim: &str, s_wer: &str, s_f0: &str, s_lufs: &str, s_peak: &str, s_clips: &str, s_dur: &str| {
        selected_persona.set(persona.to_string());
        sample_id.set(sid.to_string());
        sim.set(s_sim.to_string());
        wer.set(s_wer.to_string());
        f0_mean_delta.set(s_f0.to_string());
        lufs.set(s_lufs.to_string());
        peak_dbfs.set(s_peak.to_string());
        clipped_samples.set(s_clips.to_string());
        duration_s.set(s_dur.to_string());
        judge_error.set(None);
    };

    let run_judge = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let parse_opt_f32 = |s: &str| {
            let t = s.trim();
            if t.is_empty() { None } else { t.parse::<f32>().ok() }
        };
        let peak_val = peak_dbfs.get_untracked().trim().parse::<f32>().unwrap_or(-1.0);
        let dur_val = duration_s.get_untracked().trim().parse::<f32>().unwrap_or(6.0);
        let clips_val = clipped_samples.get_untracked().trim().parse::<u64>().unwrap_or(0);

        let metrics = VoiceAcousticMetrics {
            speaker_cosine_similarity: parse_opt_f32(&sim.get_untracked()),
            whisper_wer: parse_opt_f32(&wer.get_untracked()),
            f0_mean_hz_delta: parse_opt_f32(&f0_mean_delta.get_untracked()),
            f0_std_hz_delta: parse_opt_f32(&f0_std_delta.get_untracked()),
            speaking_rate_delta: parse_opt_f32(&rate_delta.get_untracked()),
            pause_ratio_delta: parse_opt_f32(&pause_delta.get_untracked()),
            integrated_lufs: parse_opt_f32(&lufs.get_untracked()),
            peak_dbfs: peak_val,
            clipped_samples: clips_val,
            duration_s: dur_val,
            utmos: parse_opt_f32(&utmos.get_untracked()),
        };

        let persona = selected_persona.get_untracked();
        let blind_pair = if include_blind_ab.get_untracked() {
            Some(BlindPairRequest {
                pair_id: format!("ab_{}", sample_id.get_untracked()),
                persona_id: persona.clone(),
                target_text: target_text.get_untracked(),
                candidate_a_label: cand_a_label.get_untracked(),
                candidate_b_label: cand_b_label.get_untracked(),
                synthesis_model_a: synthesis_model.get_untracked(),
                synthesis_model_b: "k2-fsa/OmniVoice-short-ref".to_string(),
                metrics_a: metrics.clone(),
                metrics_b: VoiceAcousticMetrics {
                    speaker_cosine_similarity: parse_opt_f32(&cand_b_sim.get_untracked()),
                    whisper_wer: parse_opt_f32(&cand_b_wer.get_untracked()),
                    f0_mean_hz_delta: None,
                    f0_std_hz_delta: None,
                    speaking_rate_delta: None,
                    pause_ratio_delta: None,
                    integrated_lufs: parse_opt_f32(&cand_b_lufs.get_untracked()),
                    peak_dbfs: cand_b_peak.get_untracked().trim().parse::<f32>().unwrap_or(-1.0),
                    clipped_samples: 0,
                    duration_s: cand_b_dur.get_untracked().trim().parse::<f32>().unwrap_or(8.0),
                    utmos: None,
                },
                notes: "Genesis Studio blind A/B comparison".to_string(),
            })
        } else {
            None
        };

        let req = StudioVoiceJudgeRequestDto {
            performance: VoicePerformanceJudgeRequest {
                sample_id: sample_id.get_untracked(),
                persona_id: persona,
                engine: engine.get_untracked(),
                synthesis_model: synthesis_model.get_untracked(),
                target_text: target_text.get_untracked(),
                ref_transcript: ref_transcript.get_untracked(),
                instruct_prompt: {
                    let s = instruct_prompt.get_untracked();
                    if s.trim().is_empty() { None } else { Some(s) }
                },
                metrics,
                notes: "Evaluated via Genesis Studio Cross-Model Voice Judge panel".to_string(),
            },
            blind_pair,
            judge_models: Vec::new(),
            use_ollama: use_ollama.get_untracked(),
        };

        let client = state.client();
        judging.set(true);
        judge_error.set(None);
        spawn_local(async move {
            match post_voice_judge(&client, &req).await {
                Ok(resp) => {
                    let dec = decision_label(resp.panel.decision);
                    let score = resp.panel.overall_mean;
                    judge_result.set(Some(resp));
                    state.push_toast("Voice judge scorecard updated", ToastKind::Ok);
                    announcer.announce_polite(&format!("Voice quality check finished: {dec}, {score:.2} out of 5"));
                }
                Err(err) => {
                    let msg = friendly_voice_error(&err);
                    judge_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            judging.set(false);
        });
    };

    view! {
        <div id="voice-judge-panel" class="stack" style="gap:14px;">
            <div class="panel-header" style="margin-bottom:0;flex-wrap:wrap;gap:8px;">
                <div>
                    <h2 class="panel-title heading-with-tip">
                        <span>"Cross-Model Voice Judge Scorecard"</span>
                        <HelpTip term="WER" />
                    </h2>
                    <span class="subtle advanced-only-inline">
                        "Evaluates SIM, WER, F0 delta, LUFS, and clipping across distinct cross-model judge families with blind A/B comparison and prioritized splicing/prompt revisions."
                    </span>
                </div>
                <div class="chip-row">
                    <button type="button" class="chip" on:click=move |_| apply_preset("furina", "eval_furina_01", "0.926", "0.000", "8.4", "-16.8", "-1.0", "0", "24.63")>
                        "Furina"
                    </button>
                    <button type="button" class="chip" on:click=move |_| apply_preset("composite", "eval_composite_01", "0.855", "0.000", "11.2", "-17.2", "-1.0", "0", "23.62")>
                        "Composite"
                    </button>
                    <button type="button" class="chip" on:click=move |_| apply_preset("aha", "eval_aha_01", "0.838", "0.000", "14.0", "-17.8", "-1.0", "0", "22.76")>
                        "Aha"
                    </button>
                    <button type="button" class="chip" on:click=move |_| apply_preset("remielle", "eval_remielle_01", "0.798", "0.000", "9.6", "-18.1", "-1.0", "0", "24.17")>
                        "Remielle"
                    </button>
                    <button type="button" class="chip" on:click=move |_| apply_preset("furina", "eval_clip_stress", "0.550", "0.310", "92.1", "-8.4", "0.0", "42", "31.40")>
                        "Clipping Stress Test"
                    </button>
                </div>
            </div>

            <p class="simple-hint">
                "Use this page to check how clear and natural a voice sounds before creating a full audiobook. Pick a sample button above, then press Run Quality Check."
            </p>

            <Show when=move || judge_error.get().is_some()>
                <div class="banner banner-error" role="alert">
                    {move || judge_error.get().unwrap_or_default()}
                </div>
            </Show>

            <form class="stack" style="gap:10px;" on:submit=run_judge>
                <div class="form-grid-2">
                    <div class="field">
                        <label for="vj-persona">"Persona"</label>
                        <select
                            id="vj-persona"
                            class="select"
                            prop:value=move || selected_persona.get()
                            on:change=move |ev| selected_persona.set(event_target_value(&ev))
                        >
                            <option value="composite">"Composite"</option>
                            <option value="aha">"Aha"</option>
                            <option value="remielle">"Remielle"</option>
                            <option value="furina">"Furina"</option>
                        </select>
                    </div>
                    <div class="field">
                        <label for="vj-engine">"Voice Engine"</label>
                        <select
                            id="vj-engine"
                            class="select"
                            prop:value=engine
                            on:change=move |ev| engine.set(event_target_value(&ev))
                        >
                            <option value="omnivoice">"OmniVoice"</option>
                            <option value="qwen3_tts_1_7b">"Qwen3-TTS 1.7B"</option>
                            <option value="qwen3_tts_0_6b">"Qwen3-TTS 0.6B"</option>
                        </select>
                    </div>
                </div>

                <details class="advanced-only" open=move || !is_simple()>
                    <summary class="advanced-only-summary">"Advanced audio measurements & side-by-side inputs"</summary>
                    <div class="stack" style="gap:10px;">
                        <div class="form-grid-3">
                            <div class="field">
                                <label for="vj-sample-id">"Sample ID"</label>
                                <input
                                    id="vj-sample-id"
                                    class="input mono"
                                    type="text"
                                    prop:value=sample_id
                                    on:input=move |ev| sample_id.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="field">
                                <label for="vj-synth-model">"Synthesis Model"</label>
                                <input
                                    id="vj-synth-model"
                                    class="input mono"
                                    type="text"
                                    prop:value=synthesis_model
                                    on:input=move |ev| synthesis_model.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="field">
                                <label for="vj-sim">"Speaker Similarity (SIM −1..1)"</label>
                                <input
                                    id="vj-sim"
                                    class="input mono"
                                    type="number"
                                    step="0.001"
                                    min="-1"
                                    max="1"
                                    prop:value=sim
                                    on:input=move |ev| sim.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="field">
                                <label for="vj-wer">"Whisper WER (0.00 = perfect)"</label>
                                <input
                                    id="vj-wer"
                                    class="input mono"
                                    type="number"
                                    step="0.001"
                                    min="0"
                                    prop:value=wer
                                    on:input=move |ev| wer.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="field">
                                <label for="vj-f0-mean">"F0 Mean Delta (Hz)"</label>
                                <input
                                    id="vj-f0-mean"
                                    class="input mono"
                                    type="number"
                                    step="0.1"
                                    prop:value=f0_mean_delta
                                    on:input=move |ev| f0_mean_delta.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="field">
                                <label for="vj-f0-std">"F0 Std Delta (Hz)"</label>
                                <input
                                    id="vj-f0-std"
                                    class="input mono"
                                    type="number"
                                    step="0.1"
                                    prop:value=f0_std_delta
                                    on:input=move |ev| f0_std_delta.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="field">
                                <label for="vj-lufs">"Integrated LUFS"</label>
                                <input
                                    id="vj-lufs"
                                    class="input mono"
                                    type="number"
                                    step="0.1"
                                    prop:value=lufs
                                    on:input=move |ev| lufs.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="field">
                                <label for="vj-peak">"Peak (dBFS, target −1.0)"</label>
                                <input
                                    id="vj-peak"
                                    class="input mono"
                                    type="number"
                                    step="0.1"
                                    max="6"
                                    prop:value=peak_dbfs
                                    on:input=move |ev| peak_dbfs.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="field">
                                <label for="vj-clips">"Clipped Samples"</label>
                                <input
                                    id="vj-clips"
                                    class="input mono"
                                    type="number"
                                    min="0"
                                    step="1"
                                    prop:value=clipped_samples
                                    on:input=move |ev| clipped_samples.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="field">
                                <label for="vj-dur">"Duration (s)"</label>
                                <input
                                    id="vj-dur"
                                    class="input mono"
                                    type="number"
                                    step="0.01"
                                    min="0.1"
                                    prop:value=duration_s
                                    on:input=move |ev| duration_s.set(event_target_value(&ev))
                                />
                            </div>
                        </div>

                        <div class="form-grid-3">
                            <div class="field">
                                <label for="vj-target-text">"Target Synthesis Text"</label>
                                <input
                                    id="vj-target-text"
                                    class="input"
                                    type="text"
                                    prop:value=target_text
                                    on:input=move |ev| target_text.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="field">
                                <label for="vj-ref-transcript">"Reference Transcript"</label>
                                <input
                                    id="vj-ref-transcript"
                                    class="input"
                                    type="text"
                                    prop:value=ref_transcript
                                    on:input=move |ev| ref_transcript.set(event_target_value(&ev))
                                />
                            </div>
                            <div class="field">
                                <label for="vj-instruct">"Instruct Prompt"</label>
                                <input
                                    id="vj-instruct"
                                    class="input"
                                    type="text"
                                    prop:value=instruct_prompt
                                    on:input=move |ev| instruct_prompt.set(event_target_value(&ev))
                                />
                            </div>
                        </div>

                        <div class="row" style="gap:16px;flex-wrap:wrap;align-items:center;">
                            <label class="checkbox-row" style="margin:0;">
                                <input
                                    id="vj-include-ab"
                                    type="checkbox"
                                    prop:checked=include_blind_ab
                                    on:change=move |ev| include_blind_ab.set(event_target_checked(&ev))
                                />
                                <span>"Include Blind A/B Comparison"</span>
                            </label>
                            <label class="checkbox-row" style="margin:0;">
                                <input
                                    id="vj-use-ollama"
                                    type="checkbox"
                                    prop:checked=use_ollama
                                    on:change=move |ev| use_ollama.set(event_target_checked(&ev))
                                />
                                <span>"Query Live Ollama Panel (falls back to offline heuristic when unreachable)"</span>
                            </label>
                        </div>

                        <Show when=move || include_blind_ab.get()>
                            <div class="card" style="padding:10px;background:var(--bg-elev);">
                                <div class="form-grid-3">
                                    <div class="field">
                                        <label for="vj-cand-a-label">"Candidate A Label (blinded)"</label>
                                        <input id="vj-cand-a-label" class="input" type="text" prop:value=cand_a_label on:input=move |ev| cand_a_label.set(event_target_value(&ev)) />
                                    </div>
                                    <div class="field">
                                        <label for="vj-cand-b-label">"Candidate B Label (blinded)"</label>
                                        <input id="vj-cand-b-label" class="input" type="text" prop:value=cand_b_label on:input=move |ev| cand_b_label.set(event_target_value(&ev)) />
                                    </div>
                                    <div class="field">
                                        <label for="vj-cand-b-sim">"Candidate B SIM"</label>
                                        <input id="vj-cand-b-sim" class="input mono" type="number" step="0.001" min="-1" max="1" prop:value=cand_b_sim on:input=move |ev| cand_b_sim.set(event_target_value(&ev)) />
                                    </div>
                                    <div class="field">
                                        <label for="vj-cand-b-wer">"Candidate B WER"</label>
                                        <input id="vj-cand-b-wer" class="input mono" type="number" step="0.001" min="0" prop:value=cand_b_wer on:input=move |ev| cand_b_wer.set(event_target_value(&ev)) />
                                    </div>
                                    <div class="field">
                                        <label for="vj-cand-b-lufs">"Candidate B LUFS"</label>
                                        <input id="vj-cand-b-lufs" class="input mono" type="number" step="0.1" prop:value=cand_b_lufs on:input=move |ev| cand_b_lufs.set(event_target_value(&ev)) />
                                    </div>
                                    <div class="field">
                                        <label for="vj-cand-b-dur">"Candidate B Duration (s)"</label>
                                        <input id="vj-cand-b-dur" class="input mono" type="number" step="0.01" min="0.1" prop:value=cand_b_dur on:input=move |ev| cand_b_dur.set(event_target_value(&ev)) />
                                    </div>
                                </div>
                            </div>
                        </Show>
                    </div>
                </details>

                <div class="row" style="gap:8px;align-items:center;">
                    <button type="submit" class="btn btn-primary btn-sm" disabled=judging>
                        {move || if judging.get() { "Evaluating…" } else { "⚖ Run Cross-Model Voice Judge" }}
                    </button>
                </div>
            </form>

            // Scorecard Result
            <Show when=move || judge_result.get().is_some()>
                {move || {
                    let Some(res) = judge_result.get() else {
                        return view! { <div /> }.into_any();
                    };
                    let panel = res.panel.clone();
                    let dec_cls = decision_badge_class(panel.decision);
                    let dec_txt = decision_label(panel.decision);
                    let m = res.metrics.clone();
                    let mean = panel.mean_scores;
                    let dims = [
                        ("Speaker Likeness (25%)", mean.speaker_likeness),
                        ("Emotional Range (20%)", mean.emotional_range),
                        ("Prosody & Cadence (20%)", mean.prosody_cadence),
                        ("Pronunciation / WER (20%)", mean.pronunciation_intelligibility),
                        ("Artifact Cleanliness (15%)", mean.artifact_cleanliness),
                    ];
                    let rev_list = panel.consolidated_revisions.clone();
                    let verdicts_list = panel.verdicts.clone();
                    let blind = res.blind_comparison.clone();
                    view! {
                        <div class="stack" style="gap:12px;">
                            {res.warning.clone().map(|w| view! {
                                <div class="banner banner-warn" role="status">{w}</div>
                            })}

                            // Consensus Summary Bar
                            <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                                <div class="row" style="gap:8px;flex-wrap:wrap;align-items:center;">
                                    <span class=dec_cls>{dec_txt}</span>
                                    <strong class="mono" style="font-size:1.1rem;">{format!("{:.2} / 5.00", panel.overall_mean)}</strong>
                                    <span class="badge badge-info">{format!("mode: {}", res.evaluation_mode)}</span>
                                    <span class=if panel.all_cross_model { "badge badge-ok" } else { "badge badge-danger" }>
                                        {format!("Cross-Model: {} · {} families", if panel.all_cross_model { "Verified" } else { "Failed" }, panel.distinct_families)}
                                    </span>
                                    <span class=if panel.disagreement_detected { "badge badge-warn" } else { "badge badge-ok" }>
                                        {format!("Spread: {:.2}", panel.max_spread)}
                                    </span>
                                </div>
                            </div>

                            // Acoustic Telemetry Strip (collapsed in Simple Mode)
                            <details class="advanced-only" open=move || !is_simple()>
                                <summary class="advanced-only-summary">"Show technical acoustic numbers (SIM, WER, F0, LUFS)"</summary>
                                <div class="stat-row" style="margin-top:0;">
                                    <div class="stat-box">
                                        <div class="stat-label">"SIM (Cosine)"</div>
                                        <div class="stat-value mono">{m.speaker_cosine_similarity.map(|v| format!("{v:.3}")).unwrap_or_else(|| "—".to_string())}</div>
                                    </div>
                                    <div class="stat-box">
                                        <div class="stat-label">"Whisper WER"</div>
                                        <div class="stat-value mono">{m.whisper_wer.map(|v| format!("{:.1}%", v * 100.0)).unwrap_or_else(|| "—".to_string())}</div>
                                    </div>
                                    <div class="stat-box">
                                        <div class="stat-label">"F0 Mean Δ"</div>
                                        <div class="stat-value mono">{m.f0_mean_hz_delta.map(|v| format!("{v:+.1} Hz")).unwrap_or_else(|| "—".to_string())}</div>
                                    </div>
                                    <div class="stat-box">
                                        <div class="stat-label">"LUFS"</div>
                                        <div class="stat-value mono">{m.integrated_lufs.map(|v| format!("{v:.1}")).unwrap_or_else(|| "—".to_string())}</div>
                                    </div>
                                    <div class="stat-box">
                                        <div class="stat-label">"Peak dBFS"</div>
                                        <div class="stat-value mono">{format!("{:.2}", m.peak_dbfs)}</div>
                                    </div>
                                    <div class="stat-box">
                                        <div class="stat-label">"Clipping"</div>
                                        <div class="stat-value mono">{format!("{} ({:.2}s)", m.clipped_samples, m.duration_s)}</div>
                                    </div>
                                </div>
                            </details>

                            // Weighted Rubric Bars
                            <div class="card stack" style="padding:12px;background:var(--bg-elev);gap:8px;">
                                <strong style="font-size:0.9rem;">"Rubric Dimension Mean Scores (1–5)"</strong>
                                {dims.into_iter().map(|(label, val)| {
                                    let pct = ((val / 5.0) * 100.0).clamp(0.0, 100.0);
                                    let ok = val >= 3.0;
                                    view! {
                                        <div class="row-between" style="gap:10px;">
                                            <span style="min-width:210px;font-size:0.86rem;">{label}</span>
                                            <div class="progress-track" style="flex:1;" role="progressbar" aria-valuemin="0" aria-valuemax="5" aria-valuenow=format!("{val:.2}")>
                                                <div class=if ok { "progress-fill ok" } else { "progress-fill" } style=format!("width:{pct:.1}%;")></div>
                                            </div>
                                            <span class="mono" style="min-width:44px;text-align:right;">{format!("{val:.2}")}</span>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>

                            // Blind A/B Comparison View
                            {blind.map(|ab| {
                                let (win_cls, win_lbl) = match ab.winner {
                                    BlindPairWinner::A => ("badge badge-ok", format!("Winner: A ({})", ab.candidate_a_label)),
                                    BlindPairWinner::B => ("badge badge-ok", format!("Winner: B ({})", ab.candidate_b_label)),
                                    BlindPairWinner::Tie => ("badge badge-info", "Winner: Tie".to_string()),
                                };
                                view! {
                                    <div class="card stack" style="padding:12px;background:var(--bg-elev);gap:8px;">
                                        <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                                            <strong style="font-size:0.9rem;">"Blind A/B Comparison"</strong>
                                            <div class="row" style="gap:6px;flex-wrap:wrap;">
                                                <span class=win_cls>{win_lbl}</span>
                                                <span class="badge badge-info">{format!("Confidence {:.0}%", ab.confidence * 100.0)}</span>
                                                <span class="mono subtle">{ab.judge_model}</span>
                                            </div>
                                        </div>
                                        <div class="form-grid-2">
                                            <div class="stat-box">
                                                <div class="stat-label">{format!("Candidate A · {}", ab.candidate_a_label)}</div>
                                                <div class="stat-value mono">{format!("{:.2} / 5.00", ab.candidate_a_scores.weighted_overall())}</div>
                                                <div class="subtle mono" style="font-size:0.78rem;">
                                                    {format!(
                                                        "SIM {} · EMO {} · PROS {} · WER {} · ART {}",
                                                        ab.candidate_a_scores.speaker_likeness,
                                                        ab.candidate_a_scores.emotional_range,
                                                        ab.candidate_a_scores.prosody_cadence,
                                                        ab.candidate_a_scores.pronunciation_intelligibility,
                                                        ab.candidate_a_scores.artifact_cleanliness,
                                                    )}
                                                </div>
                                            </div>
                                            <div class="stat-box">
                                                <div class="stat-label">{format!("Candidate B · {}", ab.candidate_b_label)}</div>
                                                <div class="stat-value mono">{format!("{:.2} / 5.00", ab.candidate_b_scores.weighted_overall())}</div>
                                                <div class="subtle mono" style="font-size:0.78rem;">
                                                    {format!(
                                                        "SIM {} · EMO {} · PROS {} · WER {} · ART {}",
                                                        ab.candidate_b_scores.speaker_likeness,
                                                        ab.candidate_b_scores.emotional_range,
                                                        ab.candidate_b_scores.prosody_cadence,
                                                        ab.candidate_b_scores.pronunciation_intelligibility,
                                                        ab.candidate_b_scores.artifact_cleanliness,
                                                    )}
                                                </div>
                                            </div>
                                        </div>
                                        <p class="subtle" style="margin:0;">{ab.rationale}</p>
                                    </div>
                                }
                            })}

                            // Prioritized Revision Recommendations
                            <div class="card stack" style="padding:12px;background:var(--bg-elev);gap:8px;">
                                <strong style="font-size:0.9rem;">
                                    {format!("Prioritized Splicing & Prompt Revisions ({})", rev_list.len())}
                                </strong>
                                <Show
                                    when=move || !rev_list.is_empty()
                                    fallback=move || view! {
                                        <span class="subtle">"No revisions required — acoustic profile meets gating policy."</span>
                                    }
                                >
                                    <div class="book-table-wrap">
                                        <table class="table">
                                            <thead>
                                                <tr>
                                                    <th>"Priority"</th>
                                                    <th>"Action"</th>
                                                    <th>"Target"</th>
                                                    <th>"Rationale"</th>
                                                </tr>
                                            </thead>
                                            <tbody>
                                                {panel.consolidated_revisions.iter().cloned().map(|rev| {
                                                    let p_cls = match rev.priority {
                                                        1 => "badge badge-danger",
                                                        2 => "badge badge-warn",
                                                        _ => "badge badge-info",
                                                    };
                                                    view! {
                                                        <tr>
                                                            <td><span class=p_cls>{format!("P{}", rev.priority)}</span></td>
                                                            <td class="mono">{revision_action_label(rev.action)}</td>
                                                            <td class="mono subtle">{rev.target}</td>
                                                            <td>{rev.rationale}</td>
                                                        </tr>
                                                    }
                                                }).collect_view()}
                                            </tbody>
                                        </table>
                                    </div>
                                </Show>
                            </div>

                            // Individual Judge Verdicts
                            <div class="book-table-wrap">
                                <table class="table">
                                    <thead>
                                        <tr>
                                            <th>"Judge Model"</th>
                                            <th>"Decision"</th>
                                            <th>"Overall"</th>
                                            <th>"Summary"</th>
                                        </tr>
                                    </thead>
                                    <tbody>
                                        {verdicts_list.into_iter().map(|v| {
                                            let ov = v.weighted_overall();
                                            view! {
                                                <tr>
                                                    <td class="mono">{v.judge_model}</td>
                                                    <td><span class=decision_badge_class(v.decision)>{decision_label(v.decision)}</span></td>
                                                    <td class="mono">{format!("{ov:.2}")}</td>
                                                    <td class="subtle">{v.summary}</td>
                                                </tr>
                                            }
                                        }).collect_view()}
                                    </tbody>
                                </table>
                            </div>
                        </div>
                    }.into_any()
                }}
            </Show>
        </div>
    }
}
