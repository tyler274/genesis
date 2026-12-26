//! Native automated AI model weight manager, licensing policy gate, resumable
//! SHA-256 verified downloader, and default Aha voice resolver.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio::sync::broadcast;
use voicebox_core::async_trait;

pub use crate::dto::{resolve_voice_or_default_aha, resolve_voice_or_default_design};
use crate::dto::{
    AiRuntimeConfig, DEEPSEEK_R1_32B_OLLAMA_TAG, DEFAULT_DESIGN_HF_REPO,
    DEFAULT_DESIGN_LOCAL_DIR, DistributionProfile, GEMMA4_31B_OLLAMA_TAG,
    MISTRAL_SMALL3_2_24B_OLLAMA_TAG, ModelAssetSpec, ModelDownloadState, ModelKind, ModelSource,
    ModelStatusDto, PHI4_14B_OLLAMA_TAG, QWEN3_8_27B_OLLAMA_TAG, QWEN4_OLLAMA_TAG,
    QWEN4_UNCENSORED_HF_REPO, QWEN4_UNCENSORED_OLLAMA_TAG,
};

/// Default Hugging Face Hub base URL for weight resolution.
pub const DEFAULT_HF_BASE_URL: &str = "https://huggingface.co";

/// Default broadcast channel buffer size for model download progress events.
pub const DEFAULT_EVENT_CAPACITY: usize = 128;

/// Errors produced by [`ModelManager`] and [`DownloadTransport`] implementations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ModelError {
    #[error("unknown model '{0}'")]
    UnknownModel(String),

    #[error(
        "model '{model_id}' ({license}) is non-commercial only and blocked under the 'commercial' distribution profile"
    )]
    PolicyDenied { model_id: String, license: String },

    #[error(
        "sha256 mismatch for model '{model_id}' file '{file}': expected {expected}, got {actual}"
    )]
    ChecksumMismatch {
        model_id: String,
        file: String,
        expected: String,
        actual: String,
    },

    #[error("download transport error: {0}")]
    Transport(String),

    #[error("io error: {0}")]
    Io(String),

    #[error("serialization error: {0}")]
    Serialization(String),
}

/// Progress callback invoked with `(bytes_done, bytes_total)`.
pub type DownloadProgressFn = Arc<dyn Fn(u64, Option<u64>) + Send + Sync>;

/// Mockable transport abstraction for Hugging Face file downloads and Ollama pulls/queries.
#[async_trait]
pub trait DownloadTransport: Send + Sync {
    /// Downloads a single Hugging Face file into `part_path`, honoring `resume_from` bytes.
    /// Returns the total file size in bytes written to `part_path`.
    async fn download_hf_file(
        &self,
        repo_id: &str,
        file: &str,
        part_path: &Path,
        resume_from: u64,
        on_progress: DownloadProgressFn,
    ) -> Result<u64, ModelError>;

    /// Pulls an Ollama model tag, reporting progress and returning a local handle string.
    async fn pull_ollama_tag(
        &self,
        ollama_url: &str,
        tag: &str,
        on_progress: DownloadProgressFn,
    ) -> Result<String, ModelError>;

    /// Lists locally installed Ollama model tags from `/api/tags`.
    async fn list_ollama_tags(&self, ollama_url: &str) -> Result<Vec<String>, ModelError>;
}

/// Built-in model catalog covering TTS, STT, and Ollama LLM director weights.
pub fn builtin_model_catalog() -> Vec<ModelAssetSpec> {
    vec![
        ModelAssetSpec {
            id: "Qwen/Qwen3-TTS-12Hz-1.7B-Base".to_string(),
            display_name: "Qwen3-TTS 1.7B Base".to_string(),
            kind: ModelKind::Tts,
            source: ModelSource::HuggingFace {
                repo_id: "Qwen/Qwen3-TTS-12Hz-1.7B-Base".to_string(),
                files: vec![
                    "config.json".to_string(),
                    "model.safetensors".to_string(),
                    "tokenizer.json".to_string(),
                ],
            },
            license: "Apache-2.0".to_string(),
            non_commercial_only: false,
            approx_size_mb: 3400,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: "Qwen/Qwen3-TTS-12Hz-0.6B-Base".to_string(),
            display_name: "Qwen3-TTS 0.6B Base".to_string(),
            kind: ModelKind::Tts,
            source: ModelSource::HuggingFace {
                repo_id: "Qwen/Qwen3-TTS-12Hz-0.6B-Base".to_string(),
                files: vec![
                    "config.json".to_string(),
                    "model.safetensors".to_string(),
                    "tokenizer.json".to_string(),
                ],
            },
            license: "Apache-2.0".to_string(),
            non_commercial_only: false,
            approx_size_mb: 1200,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: "k2-fsa/OmniVoice".to_string(),
            display_name: "OmniVoice (CC-BY-NC)".to_string(),
            kind: ModelKind::Tts,
            source: ModelSource::HuggingFace {
                repo_id: "k2-fsa/OmniVoice".to_string(),
                files: vec!["config.json".to_string(), "model.safetensors".to_string()],
            },
            license: "CC-BY-NC-4.0".to_string(),
            non_commercial_only: true,
            approx_size_mb: 1800,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: DEFAULT_DESIGN_HF_REPO.to_string(),
            display_name: "Design · OmniVoice Personal Default Voice".to_string(),
            kind: ModelKind::Tts,
            source: ModelSource::HuggingFace {
                repo_id: DEFAULT_DESIGN_HF_REPO.to_string(),
                files: vec![
                    "voice_bundle.json".to_string(),
                    "samples/design_ref.wav".to_string(),
                    "weights/config.json".to_string(),
                    "weights/model.safetensors".to_string(),
                    "weights/tokenizer.json".to_string(),
                    "weights/audio_tokenizer/model.safetensors".to_string(),
                ],
            },
            license: "CC-BY-NC-4.0 (Personal Use Only)".to_string(),
            non_commercial_only: true,
            approx_size_mb: 3350,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: "kokoro-82m".to_string(),
            display_name: "Kokoro-82M".to_string(),
            kind: ModelKind::Tts,
            source: ModelSource::HuggingFace {
                repo_id: "hexgrad/Kokoro-82M".to_string(),
                files: vec!["config.json".to_string(), "kokoro-v1_0.pth".to_string()],
            },
            license: "Apache-2.0".to_string(),
            non_commercial_only: false,
            approx_size_mb: 330,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: "openai/whisper-base".to_string(),
            display_name: "Whisper Base".to_string(),
            kind: ModelKind::Stt,
            source: ModelSource::HuggingFace {
                repo_id: "openai/whisper-base".to_string(),
                files: vec![
                    "config.json".to_string(),
                    "model.safetensors".to_string(),
                    "tokenizer.json".to_string(),
                ],
            },
            license: "MIT".to_string(),
            non_commercial_only: false,
            approx_size_mb: 290,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: "openai/whisper-large-v3-turbo".to_string(),
            display_name: "Whisper Large v3 Turbo".to_string(),
            kind: ModelKind::Stt,
            source: ModelSource::HuggingFace {
                repo_id: "openai/whisper-large-v3-turbo".to_string(),
                files: vec![
                    "config.json".to_string(),
                    "model.safetensors".to_string(),
                    "tokenizer.json".to_string(),
                ],
            },
            license: "MIT".to_string(),
            non_commercial_only: false,
            approx_size_mb: 1620,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: "openai/whisper-tiny".to_string(),
            display_name: "Whisper Tiny".to_string(),
            kind: ModelKind::Stt,
            source: ModelSource::HuggingFace {
                repo_id: "openai/whisper-tiny".to_string(),
                files: vec![
                    "config.json".to_string(),
                    "model.safetensors".to_string(),
                    "tokenizer.json".to_string(),
                ],
            },
            license: "MIT".to_string(),
            non_commercial_only: false,
            approx_size_mb: 150,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: QWEN4_UNCENSORED_HF_REPO.to_string(),
            display_name: "Qwen4 35B-A3B Uncensored A8E4 128K (HF)".to_string(),
            kind: ModelKind::Llm,
            source: ModelSource::HuggingFace {
                repo_id: QWEN4_UNCENSORED_HF_REPO.to_string(),
                files: vec![
                    "config.json".to_string(),
                    "model.safetensors".to_string(),
                    "tokenizer.json".to_string(),
                ],
            },
            license: "Apache-2.0".to_string(),
            non_commercial_only: false,
            approx_size_mb: 19_500,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: QWEN4_UNCENSORED_OLLAMA_TAG.to_string(),
            display_name: "Qwen4 35B-A3B Uncensored A8E4 128K (Ollama)".to_string(),
            kind: ModelKind::Llm,
            source: ModelSource::Ollama {
                tag: QWEN4_UNCENSORED_OLLAMA_TAG.to_string(),
            },
            license: "Apache-2.0".to_string(),
            non_commercial_only: false,
            approx_size_mb: 19_500,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: QWEN4_OLLAMA_TAG.to_string(),
            display_name: "Qwen4 35B-A3B (Ollama)".to_string(),
            kind: ModelKind::Llm,
            source: ModelSource::Ollama {
                tag: QWEN4_OLLAMA_TAG.to_string(),
            },
            license: "Apache-2.0".to_string(),
            non_commercial_only: false,
            approx_size_mb: 21000,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: QWEN3_8_27B_OLLAMA_TAG.to_string(),
            display_name: "Qwen3.8 27B (Ollama)".to_string(),
            kind: ModelKind::Llm,
            source: ModelSource::Ollama {
                tag: QWEN3_8_27B_OLLAMA_TAG.to_string(),
            },
            license: "Apache-2.0".to_string(),
            non_commercial_only: false,
            approx_size_mb: 17000,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: GEMMA4_31B_OLLAMA_TAG.to_string(),
            display_name: "Gemma 4 31B (Ollama Judge)".to_string(),
            kind: ModelKind::Llm,
            source: ModelSource::Ollama {
                tag: GEMMA4_31B_OLLAMA_TAG.to_string(),
            },
            license: "Gemma Terms".to_string(),
            non_commercial_only: false,
            approx_size_mb: 19_500,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: MISTRAL_SMALL3_2_24B_OLLAMA_TAG.to_string(),
            display_name: "Mistral Small 3.2 24B (Ollama Judge)".to_string(),
            kind: ModelKind::Llm,
            source: ModelSource::Ollama {
                tag: MISTRAL_SMALL3_2_24B_OLLAMA_TAG.to_string(),
            },
            license: "Apache-2.0".to_string(),
            non_commercial_only: false,
            approx_size_mb: 15_000,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: DEEPSEEK_R1_32B_OLLAMA_TAG.to_string(),
            display_name: "DeepSeek-R1 32B (Ollama Judge)".to_string(),
            kind: ModelKind::Llm,
            source: ModelSource::Ollama {
                tag: DEEPSEEK_R1_32B_OLLAMA_TAG.to_string(),
            },
            license: "MIT".to_string(),
            non_commercial_only: false,
            approx_size_mb: 19_500,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: PHI4_14B_OLLAMA_TAG.to_string(),
            display_name: "Phi-4 14B (Ollama Judge)".to_string(),
            kind: ModelKind::Llm,
            source: ModelSource::Ollama {
                tag: PHI4_14B_OLLAMA_TAG.to_string(),
            },
            license: "MIT".to_string(),
            non_commercial_only: false,
            approx_size_mb: 9_000,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: "black-forest-labs/FLUX.1-schnell".to_string(),
            display_name: "FLUX.1-schnell (Cover Gen)".to_string(),
            kind: ModelKind::ImageGen,
            source: ModelSource::HuggingFace {
                repo_id: "black-forest-labs/FLUX.1-schnell".to_string(),
                files: vec![
                    "model_index.json".to_string(),
                    "transformer/diffusion_pytorch_model.safetensors".to_string(),
                ],
            },
            license: "Apache-2.0".to_string(),
            non_commercial_only: false,
            approx_size_mb: 23_800,
            sha256_manifest: BTreeMap::new(),
        },
        ModelAssetSpec {
            id: "Tongyi-MAI/Z-Image-Turbo".to_string(),
            display_name: "Z-Image-Turbo (Cover Gen)".to_string(),
            kind: ModelKind::ImageGen,
            source: ModelSource::HuggingFace {
                repo_id: "Tongyi-MAI/Z-Image-Turbo".to_string(),
                files: vec![
                    "model_index.json".to_string(),
                    "transformer/diffusion_pytorch_model.safetensors".to_string(),
                ],
            },
            license: "Apache-2.0".to_string(),
            non_commercial_only: false,
            approx_size_mb: 12_000,
            sha256_manifest: BTreeMap::new(),
        },
    ]
}

/// Resolves the default Hugging Face Hub cache directory (`~/.cache/huggingface/hub`
/// or `$HF_HOME/hub`).
pub fn default_hf_cache_dir() -> PathBuf {
    if let Some(hub) = std::env::var_os("HF_HUB_CACHE")
        && !hub.is_empty()
    {
        return PathBuf::from(hub);
    }
    if let Some(hf_home) = std::env::var_os("HF_HOME")
        && !hf_home.is_empty()
    {
        return PathBuf::from(hf_home).join("hub");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".cache")
            .join("huggingface")
            .join("hub");
    }
    PathBuf::from(".cache/huggingface/hub")
}

/// Detects a locally packaged OmniVoice **Design** voice bundle directory.
///
/// Checks `$GENESIS_DESIGN_DIR` first, then legacy `$CALIBRE_RS_DESIGN_DIR`, then
/// [`DEFAULT_DESIGN_LOCAL_DIR`], returning the first directory containing `voice_bundle.json`.
pub fn detect_local_design_bundle_dir() -> Option<PathBuf> {
    for var in ["GENESIS_DESIGN_DIR", "CALIBRE_RS_DESIGN_DIR"] {
        if let Some(env_dir) = std::env::var_os(var)
            && !env_dir.is_empty()
        {
            let path = PathBuf::from(env_dir);
            if path.join("voice_bundle.json").is_file() {
                return Some(path);
            }
        }
    }
    let default_path = PathBuf::from(DEFAULT_DESIGN_LOCAL_DIR);
    if default_path.join("voice_bundle.json").is_file() {
        return Some(default_path);
    }
    None
}

/// Resolves a Hugging Face bearer token from `HF_TOKEN` or `~/.cache/huggingface/token`.
fn resolve_hf_token() -> Option<String> {
    if let Ok(token) = std::env::var("HF_TOKEN") {
        let trimmed = token.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        let token_path = PathBuf::from(home)
            .join(".cache")
            .join("huggingface")
            .join("token");
        if let Ok(contents) = std::fs::read_to_string(token_path) {
            let trimmed = contents.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Computes the lowercase hex SHA-256 digest of a file on disk.
pub fn compute_file_sha256(path: &Path) -> Result<String, ModelError> {
    let mut file = std::fs::File::open(path).map_err(|e| ModelError::Io(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|e| ModelError::Io(e.to_string()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(bytes_to_hex(&hasher.finalize()))
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Real `reqwest`-backed transport supporting resumable HF HTTP Range downloads and Ollama APIs.
#[derive(Debug, Clone)]
pub struct ReqwestDownloadTransport {
    client: reqwest::Client,
    hf_base_url: String,
}

impl ReqwestDownloadTransport {
    pub fn new() -> Result<Self, ModelError> {
        Self::with_hf_base_url(DEFAULT_HF_BASE_URL)
    }

    pub fn with_hf_base_url(hf_base_url: impl Into<String>) -> Result<Self, ModelError> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| ModelError::Transport(e.to_string()))?;
        Ok(Self {
            client,
            hf_base_url: hf_base_url.into().trim_end_matches('/').to_string(),
        })
    }
}

#[derive(Debug, Deserialize)]
struct OllamaTagsResponse {
    #[serde(default)]
    models: Vec<OllamaTagEntry>,
}

#[derive(Debug, Deserialize)]
struct OllamaTagEntry {
    name: String,
}

#[derive(Debug, Deserialize)]
struct OllamaPullChunk {
    #[serde(default)]
    completed: Option<u64>,
    #[serde(default)]
    total: Option<u64>,
    #[serde(default)]
    error: Option<String>,
}

#[async_trait]
impl DownloadTransport for ReqwestDownloadTransport {
    async fn download_hf_file(
        &self,
        repo_id: &str,
        file: &str,
        part_path: &Path,
        resume_from: u64,
        on_progress: DownloadProgressFn,
    ) -> Result<u64, ModelError> {
        let url = format!("{}/{repo_id}/resolve/main/{file}", self.hf_base_url);
        let mut req = self.client.get(&url);
        if let Some(token) = resolve_hf_token() {
            req = req.bearer_auth(token);
        }
        if resume_from > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={resume_from}-"));
        }

        let mut resp = req
            .send()
            .await
            .map_err(|e| ModelError::Transport(format!("GET {url} failed: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(ModelError::Transport(format!(
                "GET {url} returned HTTP {status}"
            )));
        }

        if let Some(parent) = part_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| ModelError::Io(e.to_string()))?;
        }

        let appending = resume_from > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT;
        let base_offset = if appending { resume_from } else { 0 };
        let total = resp
            .content_length()
            .map(|len| len.saturating_add(base_offset));

        let mut out = if appending {
            tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(part_path)
                .await
                .map_err(|e| ModelError::Io(e.to_string()))?
        } else {
            tokio::fs::File::create(part_path)
                .await
                .map_err(|e| ModelError::Io(e.to_string()))?
        };

        let mut written = base_offset;
        on_progress(written, total);
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| ModelError::Transport(format!("stream read error for {url}: {e}")))?
        {
            out.write_all(&chunk)
                .await
                .map_err(|e| ModelError::Io(e.to_string()))?;
            written = written.saturating_add(chunk.len() as u64);
            on_progress(written, total);
        }
        out.flush()
            .await
            .map_err(|e| ModelError::Io(e.to_string()))?;
        Ok(written)
    }

    async fn pull_ollama_tag(
        &self,
        ollama_url: &str,
        tag: &str,
        on_progress: DownloadProgressFn,
    ) -> Result<String, ModelError> {
        let base = ollama_url.trim_end_matches('/');
        let url = format!("{base}/api/pull");
        let mut resp = self
            .client
            .post(&url)
            .json(&serde_json::json!({ "name": tag, "stream": true }))
            .send()
            .await
            .map_err(|e| ModelError::Transport(format!("POST {url} failed: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(ModelError::Transport(format!(
                "POST {url} returned HTTP {status}"
            )));
        }

        let mut buf = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| ModelError::Transport(format!("ollama pull stream error: {e}")))?
        {
            buf.extend_from_slice(&chunk);
            while let Some(newline_pos) = buf.iter().position(|&b| b == b'\n') {
                let line_bytes: Vec<u8> = buf.drain(..=newline_pos).collect();
                let line = String::from_utf8_lossy(&line_bytes);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let parsed: OllamaPullChunk = serde_json::from_str(trimmed)
                    .map_err(|e| ModelError::Serialization(e.to_string()))?;
                if let Some(err) = parsed.error {
                    return Err(ModelError::Transport(format!(
                        "ollama pull '{tag}' failed: {err}"
                    )));
                }
                if let Some(done) = parsed.completed {
                    on_progress(done, parsed.total);
                }
            }
        }

        let tail = String::from_utf8_lossy(&buf);
        let trimmed = tail.trim();
        if !trimmed.is_empty() {
            let parsed: OllamaPullChunk = serde_json::from_str(trimmed)
                .map_err(|e| ModelError::Serialization(e.to_string()))?;
            if let Some(err) = parsed.error {
                return Err(ModelError::Transport(format!(
                    "ollama pull '{tag}' failed: {err}"
                )));
            }
            if let Some(done) = parsed.completed {
                on_progress(done, parsed.total);
            }
        }

        Ok(format!("ollama://{tag}"))
    }

    async fn list_ollama_tags(&self, ollama_url: &str) -> Result<Vec<String>, ModelError> {
        let base = ollama_url.trim_end_matches('/');
        let url = format!("{base}/api/tags");
        let resp = self
            .client
            .get(&url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|e| ModelError::Transport(format!("GET {url} failed: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(ModelError::Transport(format!(
                "GET {url} returned HTTP {status}"
            )));
        }
        let body: OllamaTagsResponse = resp
            .json()
            .await
            .map_err(|e| ModelError::Serialization(e.to_string()))?;
        Ok(body.models.into_iter().map(|m| m.name).collect())
    }
}

/// Automated AI model weight manager with licensing gate, local HF/Ollama scan,
/// resumable `.part` downloads, SHA-256 verification, and broadcast progress events.
pub struct ModelManager {
    hf_cache_dir: PathBuf,
    ollama_url: RwLock<String>,
    distribution_profile: RwLock<DistributionProfile>,
    catalog: Vec<ModelAssetSpec>,
    transport: Arc<dyn DownloadTransport>,
    states: Arc<Mutex<BTreeMap<String, ModelDownloadState>>>,
    events: broadcast::Sender<ModelStatusDto>,
}

impl ModelManager {
    /// Creates a [`ModelManager`] configured from an [`AiRuntimeConfig`] using the default
    /// Hugging Face cache directory and real `reqwest` transport.
    pub fn from_config(config: &AiRuntimeConfig) -> Result<Self, ModelError> {
        let transport = Arc::new(ReqwestDownloadTransport::new()?);
        Ok(Self::with_transport(
            default_hf_cache_dir(),
            config.ollama_url.clone(),
            config.distribution_profile,
            builtin_model_catalog(),
            transport,
        ))
    }

    /// Creates a [`ModelManager`] with an explicit cache directory, catalog, and transport.
    pub fn with_transport(
        hf_cache_dir: PathBuf,
        ollama_url: String,
        distribution_profile: DistributionProfile,
        catalog: Vec<ModelAssetSpec>,
        transport: Arc<dyn DownloadTransport>,
    ) -> Self {
        let (events, _) = broadcast::channel(DEFAULT_EVENT_CAPACITY);
        let mut initial_states = BTreeMap::new();
        for spec in &catalog {
            initial_states.insert(spec.id.clone(), ModelDownloadState::NotDownloaded);
        }
        Self {
            hf_cache_dir,
            ollama_url: RwLock::new(ollama_url),
            distribution_profile: RwLock::new(distribution_profile),
            catalog,
            transport,
            states: Arc::new(Mutex::new(initial_states)),
            events,
        }
    }

    /// Subscribes to live [`ModelStatusDto`] progress updates.
    pub fn subscribe(&self) -> broadcast::Receiver<ModelStatusDto> {
        self.events.subscribe()
    }

    /// Returns the active [`DistributionProfile`].
    pub fn distribution_profile(&self) -> DistributionProfile {
        *self
            .distribution_profile
            .read()
            .expect("distribution_profile lock poisoned")
    }

    /// Updates the active [`DistributionProfile`] (e.g. after `PUT /api/ai/config`).
    pub fn set_distribution_profile(&self, profile: DistributionProfile) {
        *self
            .distribution_profile
            .write()
            .expect("distribution_profile lock poisoned") = profile;
    }

    /// Updates the Ollama base URL used for scans and pulls.
    pub fn set_ollama_url(&self, ollama_url: impl Into<String>) {
        *self
            .ollama_url
            .write()
            .expect("ollama_url lock poisoned") = ollama_url.into();
    }

    /// Returns the active Ollama base URL.
    pub fn ollama_url(&self) -> String {
        self.ollama_url
            .read()
            .expect("ollama_url lock poisoned")
            .clone()
    }

    /// Returns the Hugging Face Hub cache directory for `repo_id`.
    pub fn hf_repo_dir(&self, repo_id: &str) -> PathBuf {
        let normalized = repo_id.replace('/', "--");
        self.hf_cache_dir.join(format!("models--{normalized}"))
    }

    /// Evaluates the fail-closed distribution policy for a single model asset.
    pub fn check_policy(
        spec: &ModelAssetSpec,
        profile: DistributionProfile,
    ) -> (bool, Option<String>) {
        if spec.non_commercial_only && !profile.allows_non_commercial() {
            (
                false,
                Some(format!(
                    "{} is licensed {} (non-commercial only) and excluded under the 'commercial' distribution profile",
                    spec.id, spec.license
                )),
            )
        } else {
            (true, None)
        }
    }

    /// Lists all catalog models with current download state and policy evaluation.
    pub fn list_models(&self) -> Vec<ModelStatusDto> {
        let profile = self.distribution_profile();
        let states = self.states.lock().expect("model states lock poisoned");
        self.catalog
            .iter()
            .map(|spec| {
                let state = states
                    .get(&spec.id)
                    .cloned()
                    .unwrap_or(ModelDownloadState::NotDownloaded);
                let (allowed, policy_reason) = Self::check_policy(spec, profile);
                ModelStatusDto {
                    spec: spec.clone(),
                    state,
                    allowed,
                    policy_reason,
                }
            })
            .collect()
    }

    /// Returns the status of a single model by catalog ID.
    pub fn get_model(&self, model_id: &str) -> Option<ModelStatusDto> {
        let spec = self.catalog.iter().find(|s| s.id == model_id)?;
        let profile = self.distribution_profile();
        let state = self
            .states
            .lock()
            .expect("model states lock poisoned")
            .get(&spec.id)
            .cloned()
            .unwrap_or(ModelDownloadState::NotDownloaded);
        let (allowed, policy_reason) = Self::check_policy(spec, profile);
        Some(ModelStatusDto {
            spec: spec.clone(),
            state,
            allowed,
            policy_reason,
        })
    }

    /// Scans the local Hugging Face Hub cache and Ollama `/api/tags` to refresh download states.
    ///
    /// Transport errors while contacting Ollama are treated gracefully as offline so local
    /// Hugging Face detection always succeeds.
    pub async fn scan_local(&self) -> Vec<ModelStatusDto> {
        let ollama_url = self.ollama_url();
        let ollama_tags = self
            .transport
            .list_ollama_tags(&ollama_url)
            .await
            .unwrap_or_default();

        {
            let mut states = self.states.lock().expect("model states lock poisoned");
            for spec in &self.catalog {
                if matches!(
                    states.get(&spec.id),
                    Some(ModelDownloadState::Downloading { .. })
                ) {
                    continue;
                }
                let detected = match &spec.source {
                    ModelSource::HuggingFace { repo_id, files } => {
                        if repo_id == DEFAULT_DESIGN_HF_REPO {
                            detect_local_design_bundle_dir()
                                .map(|p| p.display().to_string())
                                .or_else(|| self.find_cached_hf_snapshot(repo_id, files))
                        } else {
                            self.find_cached_hf_snapshot(repo_id, files)
                        }
                    }
                    ModelSource::Ollama { tag } => {
                        if ollama_tags.iter().any(|t| ollama_tag_matches(t, tag)) {
                            Some(format!("ollama://{tag}"))
                        } else {
                            None
                        }
                    }
                };
                if let Some(path) = detected {
                    states.insert(spec.id.clone(), ModelDownloadState::Downloaded { path });
                } else if !matches!(states.get(&spec.id), Some(ModelDownloadState::Failed { .. })) {
                    states.insert(spec.id.clone(), ModelDownloadState::NotDownloaded);
                }
            }
        }

        self.list_models()
    }

    fn find_cached_hf_snapshot(&self, repo_id: &str, files: &[String]) -> Option<String> {
        let snapshots_dir = self.hf_repo_dir(repo_id).join("snapshots");
        let entries = std::fs::read_dir(&snapshots_dir).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if files.iter().all(|file| path.join(file).is_file()) {
                return Some(path.display().to_string());
            }
        }
        None
    }

    fn set_and_emit(&self, spec: &ModelAssetSpec, state: ModelDownloadState) -> ModelStatusDto {
        let profile = self.distribution_profile();
        let (allowed, policy_reason) = Self::check_policy(spec, profile);
        {
            let mut states = self.states.lock().expect("model states lock poisoned");
            states.insert(spec.id.clone(), state.clone());
        }
        let status = ModelStatusDto {
            spec: spec.clone(),
            state,
            allowed,
            policy_reason,
        };
        let _ = self.events.send(status.clone());
        status
    }

    /// Downloads (or resumes downloading) a model asset, enforcing the fail-closed
    /// `Commercial` distribution policy and SHA-256 manifest verification.
    pub async fn download_model(&self, model_id: &str) -> Result<ModelStatusDto, ModelError> {
        let spec = self
            .catalog
            .iter()
            .find(|s| s.id == model_id)
            .cloned()
            .ok_or_else(|| ModelError::UnknownModel(model_id.to_string()))?;

        let profile = self.distribution_profile();
        let (allowed, _) = Self::check_policy(&spec, profile);
        if !allowed {
            return Err(ModelError::PolicyDenied {
                model_id: spec.id,
                license: spec.license,
            });
        }

        self.set_and_emit(
            &spec,
            ModelDownloadState::Downloading {
                bytes_done: 0,
                bytes_total: None,
            },
        );

        match &spec.source {
            ModelSource::HuggingFace { repo_id, files } => {
                let target_dir = self.hf_repo_dir(repo_id).join("snapshots").join("main");
                if let Err(err) = tokio::fs::create_dir_all(&target_dir).await {
                    let e = ModelError::Io(err.to_string());
                    self.set_and_emit(
                        &spec,
                        ModelDownloadState::Failed {
                            error: e.to_string(),
                        },
                    );
                    return Err(e);
                }

                let mut cumulative_done: u64 = 0;
                for file in files {
                    let final_path = target_dir.join(file);
                    if final_path.is_file() {
                        let expected = spec.sha256_manifest.get(file);
                        let valid = match expected {
                            Some(exp) => match compute_file_sha256(&final_path) {
                                Ok(actual) => actual.eq_ignore_ascii_case(exp),
                                Err(_) => false,
                            },
                            None => true,
                        };
                        if valid {
                            if let Ok(meta) = std::fs::metadata(&final_path) {
                                cumulative_done = cumulative_done.saturating_add(meta.len());
                            }
                            continue;
                        }
                    }

                    let part_path = part_file_path(&final_path);
                    let resume_from = std::fs::metadata(&part_path)
                        .map(|m| m.len())
                        .unwrap_or(0);

                    let spec_cb = spec.clone();
                    let states_cb = Arc::clone(&self.states);
                    let events_cb = self.events.clone();
                    let base_done = cumulative_done;
                    let progress: DownloadProgressFn = Arc::new(move |done, total| {
                        let state = ModelDownloadState::Downloading {
                            bytes_done: base_done.saturating_add(done),
                            bytes_total: total.map(|t| base_done.saturating_add(t)),
                        };
                        if let Ok(mut guard) = states_cb.lock() {
                            guard.insert(spec_cb.id.clone(), state.clone());
                        }
                        let _ = events_cb.send(ModelStatusDto {
                            spec: spec_cb.clone(),
                            state,
                            allowed: true,
                            policy_reason: None,
                        });
                    });

                    let file_bytes = match self
                        .transport
                        .download_hf_file(repo_id, file, &part_path, resume_from, progress)
                        .await
                    {
                        Ok(n) => n,
                        Err(err) => {
                            self.set_and_emit(
                                &spec,
                                ModelDownloadState::Failed {
                                    error: err.to_string(),
                                },
                            );
                            return Err(err);
                        }
                    };

                    if let Some(expected) = spec.sha256_manifest.get(file) {
                        let actual = match compute_file_sha256(&part_path) {
                            Ok(digest) => digest,
                            Err(err) => {
                                self.set_and_emit(
                                    &spec,
                                    ModelDownloadState::Failed {
                                        error: err.to_string(),
                                    },
                                );
                                return Err(err);
                            }
                        };
                        if !actual.eq_ignore_ascii_case(expected) {
                            let _ = std::fs::remove_file(&part_path);
                            let err = ModelError::ChecksumMismatch {
                                model_id: spec.id.clone(),
                                file: file.clone(),
                                expected: expected.to_ascii_lowercase(),
                                actual,
                            };
                            self.set_and_emit(
                                &spec,
                                ModelDownloadState::Failed {
                                    error: err.to_string(),
                                },
                            );
                            return Err(err);
                        }
                    }

                    if let Some(parent) = final_path.parent() {
                        tokio::fs::create_dir_all(parent)
                            .await
                            .map_err(|e| ModelError::Io(e.to_string()))?;
                    }
                    if let Err(err) = tokio::fs::rename(&part_path, &final_path).await {
                        let e = ModelError::Io(err.to_string());
                        self.set_and_emit(
                            &spec,
                            ModelDownloadState::Failed {
                                error: e.to_string(),
                            },
                        );
                        return Err(e);
                    }
                    cumulative_done = cumulative_done.saturating_add(file_bytes);
                }

                Ok(self.set_and_emit(
                    &spec,
                    ModelDownloadState::Downloaded {
                        path: target_dir.display().to_string(),
                    },
                ))
            }
            ModelSource::Ollama { tag } => {
                let ollama_url = self.ollama_url();
                let spec_cb = spec.clone();
                let states_cb = Arc::clone(&self.states);
                let events_cb = self.events.clone();
                let progress: DownloadProgressFn = Arc::new(move |done, total| {
                    let state = ModelDownloadState::Downloading {
                        bytes_done: done,
                        bytes_total: total,
                    };
                    if let Ok(mut guard) = states_cb.lock() {
                        guard.insert(spec_cb.id.clone(), state.clone());
                    }
                    let _ = events_cb.send(ModelStatusDto {
                        spec: spec_cb.clone(),
                        state,
                        allowed: true,
                        policy_reason: None,
                    });
                });

                match self
                    .transport
                    .pull_ollama_tag(&ollama_url, tag, progress)
                    .await
                {
                    Ok(path) => Ok(self.set_and_emit(&spec, ModelDownloadState::Downloaded { path })),
                    Err(err) => {
                        self.set_and_emit(
                            &spec,
                            ModelDownloadState::Failed {
                                error: err.to_string(),
                            },
                        );
                        Err(err)
                    }
                }
            }
        }
    }
}

fn part_file_path(final_path: &Path) -> PathBuf {
    let mut name = final_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".part");
    final_path.with_file_name(name)
}

fn ollama_tag_matches(installed: &str, wanted: &str) -> bool {
    if installed == wanted {
        return true;
    }
    let inst_base = installed.strip_suffix(":latest").unwrap_or(installed);
    let want_base = wanted.strip_suffix(":latest").unwrap_or(wanted);
    inst_base == want_base
}
