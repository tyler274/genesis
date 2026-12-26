//! Unified Rust Voicebox / AI Configuration, Automated Weight Manager, and Voice Profile API.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use genesis_studio::voice_cloning::DesignVoiceBundle;
use genesis_studio::{
    AiRuntimeConfig, DEFAULT_DESIGN_VOICE_ID, DistributionProfile, ModelError, ModelManager,
    ModelStatusDto, VoiceProfileDto, resolve_voice_or_default_design,
};
use serde::Serialize;
use tokio::sync::RwLock;
use voicebox_core::ProfileStore;

use crate::auth::AuthenticatedUser;
use crate::security::validate_outbound_url;
use crate::{ApiError, AppState, require_admin_if_auth_enabled, validate_safe_fs_path};

const AI_CONFIG_FILENAME: &str = "ai_config.json";

/// Response for `GET /api/ai/models`.
#[derive(Debug, Clone, Serialize)]
pub struct ModelsListResponse {
    pub distribution_profile: DistributionProfile,
    pub models: Vec<ModelStatusDto>,
}

/// Response for `GET /api/ai/voices`.
#[derive(Debug, Clone, Serialize)]
pub struct VoicesListResponse {
    pub default_voice: VoiceProfileDto,
    pub voices: Vec<VoiceProfileDto>,
}

/// Holds persisted [`AiRuntimeConfig`] and the shared [`ModelManager`] instance.
pub struct AiState {
    config: RwLock<AiRuntimeConfig>,
    state_dir: Option<PathBuf>,
    model_manager: Arc<ModelManager>,
    voicebox_data_dir_override: Option<PathBuf>,
}

impl AiState {
    /// Initializes `AiState`, loading `state_dir/ai_config.json` when present.
    pub fn new(state_dir: Option<PathBuf>) -> Self {
        let config = state_dir
            .as_deref()
            .and_then(load_config_from_dir)
            .unwrap_or_default();
        let model_manager = Arc::new(
            ModelManager::from_config(&config)
                .unwrap_or_else(|_| panic!("failed to initialize ModelManager")),
        );
        Self {
            config: RwLock::new(config),
            state_dir,
            model_manager,
            voicebox_data_dir_override: None,
        }
    }

    /// Creates `AiState` with an explicit [`ModelManager`] (useful for offline tests).
    pub fn with_model_manager(mut self, manager: Arc<ModelManager>) -> Self {
        self.model_manager = manager;
        self
    }

    /// Overrides the Voicebox data directory inspected by `GET /api/ai/voices`.
    pub fn with_voicebox_data_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.voicebox_data_dir_override = dir;
        self
    }

    /// Returns a snapshot of the active [`AiRuntimeConfig`].
    pub async fn get_config(&self) -> AiRuntimeConfig {
        self.config.read().await.clone()
    }

    /// Returns the shared [`ModelManager`].
    pub fn model_manager(&self) -> Arc<ModelManager> {
        Arc::clone(&self.model_manager)
    }

    /// Returns the server state directory when configured.
    pub fn state_dir(&self) -> Option<&Path> {
        self.state_dir.as_deref()
    }

    /// Updates and persists `default_voice_id` on the active [`AiRuntimeConfig`].
    pub async fn set_default_voice_id(&self, voice_id: String) -> std::io::Result<()> {
        let mut cfg = self.config.write().await;
        cfg.default_voice_id = voice_id;
        self.persist_config(&cfg)
    }

    fn config_path(&self) -> Option<PathBuf> {
        self.state_dir.as_ref().map(|d| d.join(AI_CONFIG_FILENAME))
    }

    fn persist_config(&self, cfg: &AiRuntimeConfig) -> std::io::Result<()> {
        let Some(path) = self.config_path() else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(cfg)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(path, bytes)
    }

    async fn effective_voicebox_dir(&self) -> PathBuf {
        if let Some(ref dir) = self.voicebox_data_dir_override {
            return dir.clone();
        }
        let cfg = self.config.read().await;
        PathBuf::from(&cfg.voicebox_data_dir)
    }
}

fn load_config_from_dir(state_dir: &Path) -> Option<AiRuntimeConfig> {
    let path = state_dir.join(AI_CONFIG_FILENAME);
    let bytes = fs::read(path).ok()?;
    let cfg: AiRuntimeConfig = serde_json::from_slice(&bytes).ok()?;
    if cfg.validate().is_ok() {
        Some(cfg)
    } else {
        None
    }
}

fn map_model_error(err: ModelError) -> ApiError {
    match err {
        ModelError::UnknownModel(msg) => ApiError::not_found(format!("unknown model: {msg}")),
        ModelError::PolicyDenied { model_id, license } => ApiError::forbidden(format!(
            "model '{model_id}' ({license}) is non-commercial only and blocked under the 'commercial' distribution profile"
        )),
        ModelError::Transport(msg) => ApiError {
            status: StatusCode::BAD_GATEWAY,
            message: format!("model download transport failed: {msg}"),
        },
        other => ApiError::internal(other.to_string()),
    }
}

fn decode_model_id(raw: &str) -> String {
    percent_encoding::percent_decode_str(raw)
        .decode_utf8_lossy()
        .into_owned()
}

/// `GET /api/ai/config` — returns the persisted [`AiRuntimeConfig`].
pub async fn api_ai_get_config(State(state): State<AppState>) -> Json<AiRuntimeConfig> {
    Json(state.ai.get_config().await)
}

/// `PUT /api/ai/config` — validates and persists [`AiRuntimeConfig`] in `state_dir/ai_config.json`.
pub async fn api_ai_put_config(
    State(state): State<AppState>,
    Json(cfg): Json<AiRuntimeConfig>,
) -> Result<Json<AiRuntimeConfig>, ApiError> {
    cfg.validate()
        .map_err(|e| ApiError::bad_request(format!("invalid AI config: {e}")))?;
    validate_outbound_url(&cfg.ollama_url)?;
    if let Some(ref cover_gen_url) = cfg.cover_gen_url {
        validate_outbound_url(cover_gen_url)?;
    }
    validate_safe_fs_path(Path::new(&cfg.voicebox_data_dir), "voicebox_data_dir")?;

    state
        .ai
        .persist_config(&cfg)
        .map_err(|e| ApiError::internal(format!("failed to persist AI config: {e}")))?;

    state
        .ai
        .model_manager
        .set_distribution_profile(cfg.distribution_profile);
    state
        .ai
        .model_manager
        .set_ollama_url(cfg.ollama_url.clone());

    *state.ai.config.write().await = cfg.clone();
    Ok(Json(cfg))
}

/// HTTP route wrapper for `PUT /api/ai/config` that enforces admin role when auth is enabled.
pub(crate) async fn api_ai_put_config_route(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(cfg): Json<AiRuntimeConfig>,
) -> Result<Json<AiRuntimeConfig>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    api_ai_put_config(State(state), Json(cfg)).await
}

/// `GET /api/ai/models` — lists all catalog models with live local download status and policy state.
pub async fn api_ai_list_models(State(state): State<AppState>) -> Json<ModelsListResponse> {
    let models = state.ai.model_manager.scan_local().await;
    let distribution_profile = state.ai.model_manager.distribution_profile();
    Json(ModelsListResponse {
        distribution_profile,
        models,
    })
}

async fn download_model_by_id(state: &AppState, model_id: &str) -> Result<Json<ModelStatusDto>, ApiError> {
    let status = state
        .ai
        .model_manager
        .download_model(model_id)
        .await
        .map_err(map_model_error)?;
    Ok(Json(status))
}

/// `POST /api/ai/models/{model_id}/download` — triggers weight download (supports percent-encoded IDs).
pub async fn api_ai_download_model(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    AxumPath(model_id): AxumPath<String>,
) -> Result<Json<ModelStatusDto>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let decoded = decode_model_id(&model_id);
    download_model_by_id(&state, &decoded).await
}

/// `POST /api/ai/models/{org}/{repo}/download` — convenience route for unencoded `org/repo` model IDs.
pub async fn api_ai_download_model_namespaced(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    AxumPath((org, repo)): AxumPath<(String, String)>,
) -> Result<Json<ModelStatusDto>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let model_id = format!("{}/{}", decode_model_id(&org), decode_model_id(&repo));
    download_model_by_id(&state, &model_id).await
}

/// `GET /api/ai/voices` — merges Voicebox profiles, detected `Design` bundle personas
/// (`Design · Composite`, `Design · Aha`, `Design · Remielle`, `Design · Furina`), and
/// SeaORM-persisted user cloned voices, resolving `default_voice` to `Design` (`design-omnivoice`)
/// when no explicit override is active.
pub async fn api_ai_list_voices(
    State(state): State<AppState>,
    req: axum::extract::Request,
) -> Json<VoicesListResponse> {
    let cfg = state.ai.get_config().await;
    let data_dir = state.ai.effective_voicebox_dir().await;
    let store = ProfileStore::new(data_dir);

    let default_engines = VoiceProfileDto::default_dual_engines();
    let mut voices: Vec<VoiceProfileDto> = match store.list_profiles_async().await {
        Ok(rows) => rows
            .into_iter()
            .map(|p| {
                let sample_path = p.samples.first().and_then(|s| {
                    s.resolved_path
                        .as_ref()
                        .map(|rp| rp.to_string_lossy().into_owned())
                        .or_else(|| Some(s.audio_path.clone()))
                });
                let is_default_aha = p.id == DEFAULT_DESIGN_VOICE_ID
                    || p.id == genesis_studio::DEFAULT_AHA_PROFILE_ID;
                let is_cloned = p.voice_type.eq_ignore_ascii_case("cloned") || !p.samples.is_empty();
                let engine = p
                    .default_engine
                    .or(p.preset_engine)
                    .unwrap_or_else(|| cfg.tts_engine.as_str().to_string());
                VoiceProfileDto {
                    id: p.id,
                    name: p.name,
                    engine,
                    is_default_aha,
                    sample_path,
                    is_cloned,
                    supported_engines: default_engines.clone(),
                }
            })
            .collect(),
        Err(_) => Vec::new(),
    };

    // Merge Design bundle personas (Composite, Aha, Remielle, Furina) when available locally.
    let design_profiles = match DesignVoiceBundle::detect() {
        Ok(Some(bundle)) => bundle.voice_profiles(),
        _ => vec![VoiceProfileDto::default_design()],
    };
    for dp in design_profiles {
        if !voices.iter().any(|v| v.id == dp.id) {
            voices.push(dp);
        }
    }

    // Merge SeaORM user cloned voices (scoped to authenticated user when present).
    if let Some(auth_db) = state.auth_db.as_deref() {
        let user_id = req
            .extensions()
            .get::<crate::auth::AuthenticatedUser>()
            .map(|u| u.user.id);
        if let Ok(user_voices) = auth_db.list_user_voices(user_id).await {
            for uv in user_voices {
                if let Some(existing) = voices.iter_mut().find(|v| v.id == uv.id) {
                    existing.name = uv.name;
                    existing.sample_path = Some(uv.composite_path);
                    existing.is_cloned = true;
                    existing.supported_engines = uv.supported_engines;
                } else {
                    let engine = uv
                        .supported_engines
                        .first()
                        .cloned()
                        .unwrap_or_else(|| cfg.tts_engine.as_str().to_string());
                    voices.push(VoiceProfileDto {
                        id: uv.id,
                        name: uv.name,
                        engine,
                        is_default_aha: false,
                        sample_path: Some(uv.composite_path),
                        is_cloned: true,
                        supported_engines: uv.supported_engines,
                    });
                }
            }
        }
    }

    if !voices
        .iter()
        .any(|v| v.id == DEFAULT_DESIGN_VOICE_ID || v.is_default_aha)
    {
        voices.push(VoiceProfileDto::default_design());
    }

    let requested = if cfg.default_voice_id.trim().is_empty() {
        None
    } else {
        Some(cfg.default_voice_id.as_str())
    };
    let default_voice = resolve_voice_or_default_design(requested, &voices);

    Json(VoicesListResponse {
        default_voice,
        voices,
    })
}
