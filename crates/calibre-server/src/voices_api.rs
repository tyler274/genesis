//! Dual-engine (`OmniVoice` + `Qwen3-TTS 1.7B/0.6B`) user voice cloning & neural Read-Aloud API.

use std::fs;
use std::path::PathBuf;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use calibre_studio::voice_cloning::{
    ClonedVoiceSummary, CreateClonedVoiceRequest, DEFAULT_CLONE_GAP_MS, DEFAULT_CLONE_SAMPLE_RATE,
    DecodedVoiceSample, DesignVoiceBundle, GUIDED_VOICE_PROMPTS, GuidedPromptScript,
    VoiceCloneError, VoiceSampleInput, combine_voice_samples, decode_voice_sample_input,
    decode_wav_mono, encode_wav_pcm16_mono, synthesize_cloned_voice_wav,
};
use calibre_studio::{DEFAULT_AHA_PROFILE_ID, DEFAULT_DESIGN_VOICE_ID, TtsEngineChoice};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::AuthenticatedUser;
use crate::auth_db::{AuthDb, UpsertUserVoiceInput, UserVoiceProfileRecord};
use crate::{ApiError, AppState};

#[derive(Debug, Serialize)]
pub struct PromptsResponse {
    pub prompts: &'static [GuidedPromptScript],
}

#[derive(Debug, Serialize)]
pub struct ClonedVoiceResponse {
    pub voice: ClonedVoiceSummary,
}

#[derive(Debug, Serialize)]
pub struct DeleteVoiceResponse {
    pub deleted: bool,
    pub id: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct VoicePreviewRequest {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub engine: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct TtsSpeakRequest {
    pub text: String,
    #[serde(default)]
    pub voice_id: Option<String>,
    #[serde(default)]
    pub engine: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
}

fn require_auth_db(state: &AppState) -> Result<&AuthDb, ApiError> {
    state
        .auth_db
        .as_deref()
        .ok_or_else(|| ApiError::internal("authentication store is not configured"))
}

fn require_user(ext: &axum::http::Extensions) -> Result<AuthenticatedUser, ApiError> {
    ext.get::<AuthenticatedUser>()
        .cloned()
        .ok_or_else(|| ApiError::unauthorized("authentication required"))
}

fn user_voices_dir(state: &AppState, voice_id: &str) -> PathBuf {
    let base = state
        .state_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from(".calibre-server-state"));
    base.join("user_voices").join(voice_id)
}

fn map_clone_err(err: VoiceCloneError) -> ApiError {
    match err {
        VoiceCloneError::InvalidWav(_)
        | VoiceCloneError::UnsupportedFormat(_)
        | VoiceCloneError::Base64(_)
        | VoiceCloneError::EmptySamples
        | VoiceCloneError::EmptySampleAudio(_)
        | VoiceCloneError::InvalidSampleRate(_)
        | VoiceCloneError::UnsupportedEngine(_) => ApiError::bad_request(err.to_string()),
        other => ApiError::internal(other.to_string()),
    }
}

fn parse_engine_choice(raw: Option<&str>, fallback: TtsEngineChoice) -> Result<TtsEngineChoice, ApiError> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(fallback);
    };
    match s.to_ascii_lowercase().as_str() {
        "omnivoice" => Ok(TtsEngineChoice::OmniVoice),
        "qwen3_tts_1_7b" | "qwen3-tts-1.7b" | "qwen3_1_7b" => Ok(TtsEngineChoice::Qwen3Tts1_7B),
        "qwen3_tts_0_6b" | "qwen3-tts-0.6b" | "qwen3_0_6b" => Ok(TtsEngineChoice::Qwen3Tts0_6B),
        "kokoro_82m" | "kokoro-82m" | "kokoro" => Ok(TtsEngineChoice::Kokoro82M),
        other => Err(ApiError::bad_request(format!(
            "unsupported TTS engine '{other}' (expected omnivoice, qwen3_tts_1_7b, or qwen3_tts_0_6b)"
        ))),
    }
}

fn record_to_summary(rec: UserVoiceProfileRecord) -> ClonedVoiceSummary {
    ClonedVoiceSummary {
        id: rec.id,
        name: rec.name,
        description: rec.description,
        language: rec.language,
        supported_engines: rec.supported_engines,
        sample_count: rec.sample_count,
        total_duration_secs: (rec.total_duration_ms as f32) / 1000.0,
        is_user_created: true,
        is_default: rec.is_default,
        sample_path: rec.composite_path,
        transcript: rec.transcript,
        sha256: rec.sha256,
    }
}

fn sanitize_label(label: &str, idx: usize) -> String {
    let cleaned: String = label
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(40)
        .collect();
    if cleaned.is_empty() {
        format!("sample_{idx}")
    } else {
        cleaned.to_ascii_lowercase()
    }
}

fn wav_response(bytes: Vec<u8>) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("audio/wav")),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        bytes,
    )
        .into_response()
}

fn write_ephemeral_silence_wav(state: &AppState) -> Result<PathBuf, ApiError> {
    let base = state
        .state_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from(".calibre-server-state"));
    let dir = base.join("tts_cache");
    fs::create_dir_all(&dir).map_err(|e| ApiError::internal(e.to_string()))?;
    let path = dir.join("design_fallback_ref.wav");
    if !path.is_file() {
        // Minimal 1-second 24 kHz sine tone so fixture synthesis works even when Design bundle isn't on disk.
        let samples: Vec<f32> = (0..DEFAULT_CLONE_SAMPLE_RATE)
            .map(|i| {
                let t = i as f32 / DEFAULT_CLONE_SAMPLE_RATE as f32;
                (t * 2.0 * std::f32::consts::PI * 220.0).sin() * 0.25
            })
            .collect();
        let wav = encode_wav_pcm16_mono(&samples, DEFAULT_CLONE_SAMPLE_RATE);
        fs::write(&path, wav).map_err(|e| ApiError::internal(e.to_string()))?;
    }
    Ok(path)
}

async fn resolve_voice_reference(
    state: &AppState,
    user_id: Option<i64>,
    voice_id: Option<&str>,
) -> Result<(PathBuf, Option<String>, String), ApiError> {
    let cfg = state.ai.get_config().await;
    let requested = voice_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let d = cfg.default_voice_id.trim();
            if d.is_empty() { None } else { Some(d) }
        });

    if let Some(vid) = requested {
        // 1. Check SeaORM user voices first.
        if let Some(auth_db) = state.auth_db.as_deref()
            && let Ok(Some((rec, _))) = auth_db.get_user_voice(vid).await
            && user_id.is_none_or(|uid| uid == rec.user_id)
        {
            let path = PathBuf::from(&rec.composite_path);
            let transcript = if rec.transcript.trim().is_empty() {
                None
            } else {
                Some(rec.transcript)
            };
            return Ok((path, transcript, rec.language));
        }

        // 2. Check bundled Design personas.
        if let Ok(Some(bundle)) = DesignVoiceBundle::detect() {
            if vid == DEFAULT_DESIGN_VOICE_ID || vid == DEFAULT_AHA_PROFILE_ID {
                return Ok((
                    bundle.composite_sample_path(),
                    bundle.composite_transcript.clone(),
                    "en".to_string(),
                ));
            }
            if vid == "design-aha"
                && let Some(p) = bundle.style_sample_path("aha")
            {
                return Ok((p, None, "en".to_string()));
            }
            if vid == "design-remielle"
                && let Some(p) = bundle
                    .style_sample_path("remielle_1")
                    .or_else(|| bundle.style_sample_path("remielle_2"))
            {
                return Ok((p, None, "en".to_string()));
            }
            if vid == "design-furina"
                && let Some(p) = bundle.style_sample_path("furina_1")
            {
                return Ok((p, None, "en".to_string()));
            }
        }
    }

    // 3. Fallback to Design default bundle or deterministic reference WAV.
    if let Ok(Some(bundle)) = DesignVoiceBundle::detect() {
        let path = bundle.composite_sample_path();
        if path.is_file() {
            return Ok((
                path,
                bundle.composite_transcript.clone(),
                "en".to_string(),
            ));
        }
    }

    Ok((
        write_ephemeral_silence_wav(state)?,
        Some("Design narrator reference".to_string()),
        "en".to_string(),
    ))
}

/// `GET /api/ai/voices/prompts` — returns friendly guided recording scripts.
pub async fn api_voice_prompts() -> Json<PromptsResponse> {
    Json(PromptsResponse {
        prompts: GUIDED_VOICE_PROMPTS,
    })
}

/// `POST /api/ai/voices/clone` — creates a multi-sample user cloned voice profile.
pub async fn api_clone_voice(
    State(state): State<AppState>,
    req: axum::extract::Request,
) -> Result<(StatusCode, Json<ClonedVoiceResponse>), ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;

    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024 * 1024)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read body: {e}")))?;
    let payload: CreateClonedVoiceRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?;

    let name = payload.name.trim().to_string();
    if name.is_empty() {
        return Err(ApiError::bad_request("voice name is required"));
    }
    if payload.samples.is_empty() {
        return Err(ApiError::bad_request("at least one WAV sample is required"));
    }

    let mut decoded: Vec<DecodedVoiceSample> = Vec::with_capacity(payload.samples.len());
    for s in &payload.samples {
        decoded.push(decode_voice_sample_input(s).map_err(map_clone_err)?);
    }

    let combined = combine_voice_samples(&decoded, DEFAULT_CLONE_SAMPLE_RATE, DEFAULT_CLONE_GAP_MS)
        .map_err(map_clone_err)?;

    let voice_id = format!("user-{}", Uuid::new_v4().simple());
    let dir = user_voices_dir(&state, &voice_id);
    let samples_dir = dir.join("samples");
    fs::create_dir_all(&samples_dir).map_err(|e| ApiError::internal(e.to_string()))?;

    let composite_path = dir.join("composite.wav");
    fs::write(&composite_path, &combined.wav_bytes)
        .map_err(|e| ApiError::internal(e.to_string()))?;

    let supported_engines = payload.engine_target.supported_engines();
    let rec = auth_db
        .upsert_user_voice(
            principal.user.id,
            UpsertUserVoiceInput {
                id: voice_id.clone(),
                name,
                description: payload.description.filter(|d| !d.trim().is_empty()),
                language: if payload.language.trim().is_empty() {
                    "en".to_string()
                } else {
                    payload.language.trim().to_string()
                },
                supported_engines,
                composite_path: composite_path.display().to_string(),
                transcript: combined.transcript,
                total_duration_ms: (combined.total_duration_secs * 1000.0).round() as i64,
                sha256: combined.sha256,
                is_default: payload.set_as_default,
            },
        )
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;

    for (idx, d) in decoded.iter().enumerate() {
        let filename = format!("{idx}_{}.wav", sanitize_label(&d.label, idx));
        let path = samples_dir.join(filename);
        let wav_bytes = encode_wav_pcm16_mono(&d.samples, d.sample_rate);
        fs::write(&path, wav_bytes).map_err(|e| ApiError::internal(e.to_string()))?;
        let duration_ms = ((d.samples.len() as f64 / d.sample_rate as f64) * 1000.0).round() as i64;
        auth_db
            .add_user_voice_sample(
                &voice_id,
                &d.label,
                &path.display().to_string(),
                d.transcript.as_deref().unwrap_or(""),
                duration_ms,
            )
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
    }

    if payload.set_as_default {
        let _ = state.ai.set_default_voice_id(voice_id.clone()).await;
    }

    let (fresh, _) = auth_db
        .get_user_voice(&rec.id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .ok_or_else(|| ApiError::internal("created voice vanished"))?;

    Ok((
        StatusCode::CREATED,
        Json(ClonedVoiceResponse {
            voice: record_to_summary(fresh),
        }),
    ))
}

/// `POST /api/ai/voices/{id}/samples` — appends a WAV sample and rebuilds `composite.wav`.
pub async fn api_add_voice_sample(
    State(state): State<AppState>,
    AxumPath(voice_id): AxumPath<String>,
    req: axum::extract::Request,
) -> Result<Json<ClonedVoiceResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;

    let (existing, existing_samples) = auth_db
        .get_user_voice(&voice_id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .ok_or_else(|| ApiError::not_found(format!("voice '{voice_id}' not found")))?;
    if existing.user_id != principal.user.id {
        return Err(ApiError::forbidden("voice belongs to another user"));
    }

    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read body: {e}")))?;
    let input: VoiceSampleInput = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?;

    let new_sample = decode_voice_sample_input(&input).map_err(map_clone_err)?;
    let dir = user_voices_dir(&state, &voice_id);
    let samples_dir = dir.join("samples");
    fs::create_dir_all(&samples_dir).map_err(|e| ApiError::internal(e.to_string()))?;

    let idx = existing_samples.len();
    let filename = format!("{idx}_{}.wav", sanitize_label(&new_sample.label, idx));
    let new_path = samples_dir.join(filename);
    let new_wav_bytes = encode_wav_pcm16_mono(&new_sample.samples, new_sample.sample_rate);
    fs::write(&new_path, new_wav_bytes).map_err(|e| ApiError::internal(e.to_string()))?;
    let duration_ms =
        ((new_sample.samples.len() as f64 / new_sample.sample_rate as f64) * 1000.0).round() as i64;
    auth_db
        .add_user_voice_sample(
            &voice_id,
            &new_sample.label,
            &new_path.display().to_string(),
            new_sample.transcript.as_deref().unwrap_or(""),
            duration_ms,
        )
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;

    // Rebuild composite WAV from all persisted samples.
    let mut all_decoded: Vec<DecodedVoiceSample> = Vec::with_capacity(existing_samples.len() + 1);
    for s in &existing_samples {
        let raw = fs::read(&s.sample_path).map_err(|e| ApiError::internal(e.to_string()))?;
        let (pcm, sr) = decode_wav_mono(&raw).map_err(map_clone_err)?;
        all_decoded.push(DecodedVoiceSample {
            label: s.label.clone(),
            samples: pcm,
            sample_rate: sr,
            transcript: if s.transcript.trim().is_empty() {
                None
            } else {
                Some(s.transcript.clone())
            },
        });
    }
    all_decoded.push(new_sample);

    let combined = combine_voice_samples(&all_decoded, DEFAULT_CLONE_SAMPLE_RATE, DEFAULT_CLONE_GAP_MS)
        .map_err(map_clone_err)?;
    let composite_path = dir.join("composite.wav");
    fs::write(&composite_path, &combined.wav_bytes)
        .map_err(|e| ApiError::internal(e.to_string()))?;

    let updated = auth_db
        .upsert_user_voice(
            principal.user.id,
            UpsertUserVoiceInput {
                id: existing.id,
                name: existing.name,
                description: existing.description,
                language: existing.language,
                supported_engines: existing.supported_engines,
                composite_path: composite_path.display().to_string(),
                transcript: combined.transcript,
                total_duration_ms: (combined.total_duration_secs * 1000.0).round() as i64,
                sha256: combined.sha256,
                is_default: existing.is_default,
            },
        )
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;

    Ok(Json(ClonedVoiceResponse {
        voice: record_to_summary(updated),
    }))
}

/// `POST /api/ai/voices/{id}/preview` — synthesizes a preview WAV using `OmniVoice` or `Qwen3-TTS`.
pub async fn api_preview_voice(
    State(state): State<AppState>,
    AxumPath(voice_id): AxumPath<String>,
    req: axum::extract::Request,
) -> Result<Response, ApiError> {
    let user_id = req.extensions().get::<AuthenticatedUser>().map(|u| u.user.id);
    let bytes = axum::body::to_bytes(req.into_body(), 1024 * 64)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read body: {e}")))?;
    let payload: VoicePreviewRequest = if bytes.is_empty() {
        VoicePreviewRequest::default()
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?
    };

    let cfg = state.ai.get_config().await;
    let engine = parse_engine_choice(payload.engine.as_deref(), cfg.tts_engine)?;
    let (ref_path, ref_text, default_lang) =
        resolve_voice_reference(&state, user_id, Some(&voice_id)).await?;
    let text = payload
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Hello, this is a preview of my cloned reading voice.");
    let lang = payload
        .language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&default_lang);

    let wav = synthesize_cloned_voice_wav(
        text,
        &ref_path,
        ref_text.as_deref(),
        engine,
        lang,
        None,
    )
    .await
    .map_err(map_clone_err)?;

    Ok(wav_response(wav))
}

/// `DELETE /api/ai/voices/{id}` — deletes a user cloned voice profile and its WAV directory.
pub async fn api_delete_voice(
    State(state): State<AppState>,
    AxumPath(voice_id): AxumPath<String>,
    req: axum::extract::Request,
) -> Result<Json<DeleteVoiceResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;

    let deleted = auth_db
        .delete_user_voice(principal.user.id, &voice_id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    if !deleted {
        return Err(ApiError::not_found(format!("voice '{voice_id}' not found")));
    }

    let dir = user_voices_dir(&state, &voice_id);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }

    Ok(Json(DeleteVoiceResponse {
        deleted: true,
        id: voice_id,
    }))
}

/// `POST /api/tts/speak` — neural Read-Aloud synthesis using user voice or `Design` default.
pub async fn api_tts_speak(
    State(state): State<AppState>,
    req: axum::extract::Request,
) -> Result<Response, ApiError> {
    let user_id = req.extensions().get::<AuthenticatedUser>().map(|u| u.user.id);
    let bytes = axum::body::to_bytes(req.into_body(), 256 * 1024)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read body: {e}")))?;
    let payload: TtsSpeakRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?;

    let text = payload.text.trim();
    if text.is_empty() {
        return Err(ApiError::bad_request("text is required"));
    }

    let cfg = state.ai.get_config().await;
    let engine = parse_engine_choice(payload.engine.as_deref(), cfg.tts_engine)?;
    let (ref_path, ref_text, default_lang) =
        resolve_voice_reference(&state, user_id, payload.voice_id.as_deref()).await?;
    let lang = payload
        .language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&default_lang);

    let wav = synthesize_cloned_voice_wav(
        text,
        &ref_path,
        ref_text.as_deref(),
        engine,
        lang,
        None,
    )
    .await
    .map_err(map_clone_err)?;

    Ok(wav_response(wav))
}
