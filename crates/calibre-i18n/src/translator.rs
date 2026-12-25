//! Native translation backends (Gemini Interactions API & Ollama local fallback)
//! plus disk-backed [`LocaleBundleCache`] for caching generated UI locale packs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use crate::languages::{TextDirection, lookup_language};
use crate::locales::{LocaleBundle, builtin_locale_bundle};
use crate::script_tools::{RubyDisplayMode, analyze_script, flatten_ruby_for_tts, parse_ruby_text, render_ruby_html};

/// Default Gemini Interactions API base URL.
pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";
/// Default Gemini translation model (`gemini-4-neon`; prefer Neon or Helium over Hydrogen).
pub const DEFAULT_GEMINI_MODEL: &str = "gemini-4-neon";
/// Recommended Gemini translation models (`gemini-4-neon` default, `gemini-4-helium` option for Helium/Antigravity endpoints).
pub const RECOMMENDED_GEMINI_TRANSLATION_MODELS: &[&str] = &["gemini-4-neon", "gemini-4-helium"];
/// Default local Ollama base URL.
pub const DEFAULT_OLLAMA_BASE_URL: &str = "http://127.0.0.1:11434";
/// Default local Ollama model matching the workspace director default.
pub const DEFAULT_OLLAMA_MODEL: &str =
    "hf.co/MobiusDevelopment/Qwen4-35B-A3B-Uncensored-A8E4-128K";

/// Input request for translating literary or UI text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationRequest {
    pub text: String,
    pub source_lang: Option<String>,
    pub target_lang: String,
    pub include_furigana: bool,
    pub include_vocalization: bool,
    pub preserve_cantillation: bool,
    pub preserve_tones: bool,
    pub context: Option<String>,
}

/// Structured output returned by a [`TranslationBackend`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationResponse {
    pub translated_text: String,
    pub ruby_html: Option<String>,
    pub tts_phonetic_text: String,
    pub detected_source_lang: String,
    pub target_lang: String,
    pub direction: TextDirection,
    pub linguistic_notes: Vec<String>,
    pub provider_used: String,
    pub model_used: String,
}

/// Errors produced by translation backends and locale cache operations.
#[derive(Debug, Error)]
pub enum TranslationError {
    #[error("missing API key environment variable: {0}")]
    MissingApiKey(&'static str),
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("provider returned error status {status}: {body}")]
    ProviderStatus { status: u16, body: String },
    #[error("failed to parse provider response: {0}")]
    Parse(String),
    #[error("invalid locale code for cache path: {0}")]
    InvalidLocaleCode(String),
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Async trait implemented by translation providers.
#[async_trait]
pub trait TranslationBackend: Send + Sync {
    /// Translates `req` into `req.target_lang`, preserving linguistic annotations as requested.
    async fn translate(&self, req: &TranslationRequest) -> Result<TranslationResponse, TranslationError>;
}

#[derive(Debug, Deserialize)]
struct RawModelTranslation {
    translated_text: String,
    #[serde(default)]
    ruby_html: Option<String>,
    #[serde(default)]
    tts_phonetic_text: Option<String>,
    #[serde(default)]
    detected_source_lang: Option<String>,
    #[serde(default)]
    linguistic_notes: Vec<String>,
}

fn build_system_instruction(req: &TranslationRequest) -> String {
    let mut rules = vec![
        "You are an expert literary and linguistic translator.".to_string(),
        "Return ONLY valid JSON matching the requested schema.".to_string(),
        "Preserve meaning, register, and paragraph structure accurately.".to_string(),
    ];

    if req.include_vocalization {
        rules.push(
            "For Semitic scripts (Hebrew, Aramaic, Syriac, Arabic), include accurate vowel points \
             (niqqud U+05B0..U+05C7, Arabic harakat/tashkeel U+064B..U+065F & U+0670, Syriac points)."
                .to_string(),
        );
    }
    if req.preserve_cantillation {
        rules.push(
            "Preserve cantillation, te'amim (U+0591..U+05AF), Qur'anic waqf/tajweed marks \
             (U+0610..U+061A, U+06D6..U+06ED), and Vedic svara marks faithfully."
                .to_string(),
        );
    }
    if req.preserve_tones {
        rules.push(
            "Preserve all tonal diacritics accurately for tonal languages (Vietnamese, Pinyin, \
             Yoruba, Igbo, Hausa, Twi, Thai, Lao, Navajo, etc.)."
                .to_string(),
        );
    }
    if req.include_furigana {
        rules.push(
            "For Japanese/Chinese targets, annotate readings using HTML ruby markup \
             <ruby>漢字<rt>かんじ</rt></ruby> in ruby_html and emit phonetic-only reading text \
             in tts_phonetic_text so screen readers and TTS speak each word once."
                .to_string(),
        );
    }

    rules.join(" ")
}

fn build_user_prompt(req: &TranslationRequest) -> String {
    let source = req.source_lang.as_deref().unwrap_or("auto");
    let ctx = req
        .context
        .as_deref()
        .filter(|c| !c.trim().is_empty())
        .map(|c| format!("\nContext: {c}"))
        .unwrap_or_default();

    format!(
        "Translate from `{source}` to `{target}`.\n\
         Flags: include_furigana={furigana}, include_vocalization={voc}, \
         preserve_cantillation={cant}, preserve_tones={tones}.{ctx}\n\n\
         Text:\n{text}",
        target = req.target_lang,
        furigana = req.include_furigana,
        voc = req.include_vocalization,
        cant = req.preserve_cantillation,
        tones = req.preserve_tones,
        text = req.text,
    )
}

fn translation_response_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "translated_text": { "type": "string" },
            "ruby_html": { "type": ["string", "null"] },
            "tts_phonetic_text": { "type": "string" },
            "detected_source_lang": { "type": "string" },
            "linguistic_notes": {
                "type": "array",
                "items": { "type": "string" }
            }
        },
        "required": ["translated_text", "tts_phonetic_text", "detected_source_lang", "linguistic_notes"]
    })
}

fn strip_code_fences(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let rest = rest
            .strip_prefix("json")
            .or_else(|| rest.strip_prefix("JSON"))
            .unwrap_or(rest);
        if let Some(end) = rest.rfind("```") {
            return rest[..end].trim();
        }
    }
    trimmed
}

fn extract_interactions_text(body: &Value) -> Option<String> {
    // Gemini Interactions API: `.steps[].content[].text` where `type == "model_output"`.
    if let Some(steps) = body.get("steps").and_then(Value::as_array) {
        let mut collected = String::new();
        for step in steps {
            let step_is_model = step
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t == "model_output");
            if let Some(contents) = step.get("content").and_then(Value::as_array) {
                for item in contents {
                    let item_type = item.get("type").and_then(Value::as_str);
                    let matches_model = step_is_model
                        || item_type == Some("model_output")
                        || item_type == Some("text");
                    if matches_model
                        && let Some(text) = item.get("text").and_then(Value::as_str)
                    {
                        collected.push_str(text);
                    }
                }
            }
        }
        if !collected.trim().is_empty() {
            return Some(collected);
        }
    }

    // Secondary Interactions API / outputs[] shape fallback.
    if let Some(outputs) = body.get("outputs").and_then(Value::as_array) {
        let mut collected = String::new();
        for item in outputs {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                collected.push_str(text);
            }
        }
        if !collected.trim().is_empty() {
            return Some(collected);
        }
    }

    // Direct JSON object response fallback.
    if body.get("translated_text").is_some() {
        return serde_json::to_string(body).ok();
    }

    None
}

fn finalize_response(
    raw_json: &str,
    req: &TranslationRequest,
    provider: &str,
    model: &str,
) -> Result<TranslationResponse, TranslationError> {
    let cleaned = strip_code_fences(raw_json);
    let parsed: RawModelTranslation = serde_json::from_str(cleaned).map_err(|e| {
        TranslationError::Parse(format!("invalid translation JSON ({e}): {cleaned}"))
    })?;

    let ruby_html = match parsed.ruby_html.filter(|s| !s.trim().is_empty()) {
        Some(html) => Some(html),
        None if req.include_furigana => {
            let segs = parse_ruby_text(&parsed.translated_text);
            if segs.iter().any(|s| s.reading.is_some()) {
                Some(render_ruby_html(&segs, RubyDisplayMode::ShowAbove))
            } else {
                None
            }
        }
        None => None,
    };

    let tts_phonetic_text = match parsed.tts_phonetic_text.filter(|s| !s.trim().is_empty()) {
        Some(tts) => tts,
        None => {
            if let Some(ref html) = ruby_html {
                flatten_ruby_for_tts(html)
            } else {
                flatten_ruby_for_tts(&parsed.translated_text)
            }
        }
    };

    let detected_source_lang = parsed
        .detected_source_lang
        .filter(|s| !s.trim().is_empty())
        .or_else(|| req.source_lang.clone())
        .unwrap_or_else(|| "und".to_string());

    let direction = lookup_language(&req.target_lang)
        .map(|l| l.direction)
        .unwrap_or_else(|| analyze_script(&parsed.translated_text).recommended_direction);

    Ok(TranslationResponse {
        translated_text: parsed.translated_text,
        ruby_html,
        tts_phonetic_text,
        detected_source_lang,
        target_lang: req.target_lang.clone(),
        direction,
        linguistic_notes: parsed.linguistic_notes,
        provider_used: provider.to_string(),
        model_used: model.to_string(),
    })
}

/// Translation client backed by the modern Gemini Interactions API (`POST /v1beta/interactions`).
#[derive(Debug, Clone)]
pub struct GeminiTranslator {
    base_url: String,
    api_key: String,
    model: String,
    client: reqwest::Client,
}

impl GeminiTranslator {
    /// Creates a new client targeting [`DEFAULT_GEMINI_BASE_URL`] and [`DEFAULT_GEMINI_MODEL`].
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            base_url: DEFAULT_GEMINI_BASE_URL.to_string(),
            api_key: api_key.into(),
            model: DEFAULT_GEMINI_MODEL.to_string(),
            client: reqwest::Client::new(),
        }
    }

    /// Constructs a client from `GEMINI_API_KEY` (and optional `GEMINI_BASE_URL` /
    /// `GEMINI_TRANSLATION_MODEL`).
    pub fn from_env() -> Result<Self, TranslationError> {
        let api_key = std::env::var("GEMINI_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())
            .ok_or(TranslationError::MissingApiKey("GEMINI_API_KEY"))?;
        let mut translator = Self::new(api_key);
        if let Ok(base_url) = std::env::var("GEMINI_BASE_URL")
            && !base_url.trim().is_empty()
        {
            translator.base_url = base_url.trim_end_matches('/').to_string();
        }
        if let Ok(model) = std::env::var("GEMINI_TRANSLATION_MODEL")
            && !model.trim().is_empty()
        {
            translator.model = model;
        }
        Ok(translator)
    }

    /// Overrides the Gemini API base URL (e.g. for local mock servers in tests).
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    /// Overrides the Gemini model (prefer `gemini-4-neon` or `gemini-4-helium` over Hydrogen; also supports `gemini-3.5-flash-lite`).
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    /// Builds the JSON request body for `POST /v1beta/interactions`.
    pub fn build_payload(&self, req: &TranslationRequest) -> Value {
        json!({
            "model": self.model,
            "system_instruction": build_system_instruction(req),
            "input": build_user_prompt(req),
            "response_format": translation_response_schema(),
        })
    }
}

#[async_trait]
impl TranslationBackend for GeminiTranslator {
    async fn translate(&self, req: &TranslationRequest) -> Result<TranslationResponse, TranslationError> {
        let url = format!("{}/v1beta/interactions", self.base_url);
        let payload = self.build_payload(req);

        let resp = self
            .client
            .post(&url)
            .header("x-goog-api-key", &self.api_key)
            .json(&payload)
            .send()
            .await?;

        let status = resp.status();
        let body_text = resp.text().await?;
        if !status.is_success() {
            return Err(TranslationError::ProviderStatus {
                status: status.as_u16(),
                body: body_text,
            });
        }

        let body_json: Value = serde_json::from_str(&body_text).map_err(|e| {
            TranslationError::Parse(format!("invalid Gemini envelope JSON ({e}): {body_text}"))
        })?;

        let extracted = extract_interactions_text(&body_json).ok_or_else(|| {
            TranslationError::Parse(format!(
                "missing model_output text in Gemini response: {body_text}"
            ))
        })?;

        finalize_response(&extracted, req, "gemini", &self.model)
    }
}

/// Local translation fallback backed by Ollama (`POST /api/chat`).
#[derive(Debug, Clone)]
pub struct OllamaTranslator {
    base_url: String,
    model: String,
    client: reqwest::Client,
}

impl Default for OllamaTranslator {
    fn default() -> Self {
        Self::new()
    }
}

impl OllamaTranslator {
    /// Creates a new client targeting [`DEFAULT_OLLAMA_BASE_URL`] and [`DEFAULT_OLLAMA_MODEL`].
    pub fn new() -> Self {
        Self {
            base_url: DEFAULT_OLLAMA_BASE_URL.to_string(),
            model: DEFAULT_OLLAMA_MODEL.to_string(),
            client: reqwest::Client::new(),
        }
    }

    /// Constructs a client from optional `OLLAMA_URL` / `OLLAMA_TRANSLATION_MODEL`.
    pub fn from_env() -> Self {
        let mut translator = Self::new();
        if let Ok(url) = std::env::var("OLLAMA_URL")
            && !url.trim().is_empty()
        {
            translator.base_url = url.trim_end_matches('/').to_string();
        }
        if let Ok(model) = std::env::var("OLLAMA_TRANSLATION_MODEL")
            && !model.trim().is_empty()
        {
            translator.model = model;
        }
        translator
    }

    /// Overrides the Ollama base URL.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    /// Overrides the Ollama model tag.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }
}

#[async_trait]
impl TranslationBackend for OllamaTranslator {
    async fn translate(&self, req: &TranslationRequest) -> Result<TranslationResponse, TranslationError> {
        let url = format!("{}/api/chat", self.base_url);
        let payload = json!({
            "model": self.model,
            "stream": false,
            "format": "json",
            "messages": [
                { "role": "system", "content": build_system_instruction(req) },
                { "role": "user", "content": build_user_prompt(req) }
            ]
        });

        let resp = self.client.post(&url).json(&payload).send().await?;
        let status = resp.status();
        let body_text = resp.text().await?;
        if !status.is_success() {
            return Err(TranslationError::ProviderStatus {
                status: status.as_u16(),
                body: body_text,
            });
        }

        let body_json: Value = serde_json::from_str(&body_text).map_err(|e| {
            TranslationError::Parse(format!("invalid Ollama envelope JSON ({e}): {body_text}"))
        })?;

        let content = body_json
            .pointer("/message/content")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| {
                if body_json.get("translated_text").is_some() {
                    serde_json::to_string(&body_json).ok()
                } else {
                    None
                }
            })
            .ok_or_else(|| {
                TranslationError::Parse(format!("missing message.content in Ollama response: {body_text}"))
            })?;

        finalize_response(&content, req, "ollama", &self.model)
    }
}

/// Disk-backed JSON cache (`{cache_dir}/{lang}.json`) for generated UI locale packs.
#[derive(Debug, Clone)]
pub struct LocaleBundleCache {
    cache_dir: PathBuf,
}

impl LocaleBundleCache {
    /// Creates a cache rooted at `cache_dir`.
    pub fn new(cache_dir: impl Into<PathBuf>) -> Self {
        Self {
            cache_dir: cache_dir.into(),
        }
    }

    /// Returns the cache directory path.
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Returns the sanitized JSON path for `lang`.
    pub fn bundle_path(&self, lang: &str) -> Result<PathBuf, TranslationError> {
        let trimmed = lang.trim();
        let valid = !trimmed.is_empty()
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid {
            return Err(TranslationError::InvalidLocaleCode(lang.to_string()));
        }
        Ok(self.cache_dir.join(format!("{trimmed}.json")))
    }

    /// Loads a cached [`LocaleBundle`] from disk if it exists.
    pub fn load(&self, lang: &str) -> Result<Option<LocaleBundle>, TranslationError> {
        let path = self.bundle_path(lang)?;
        if !path.exists() {
            return Ok(None);
        }
        let data = std::fs::read_to_string(path)?;
        let bundle: LocaleBundle = serde_json::from_str(&data)?;
        Ok(Some(bundle))
    }

    /// Saves a [`LocaleBundle`] to `{cache_dir}/{lang}.json`, creating directories as needed.
    pub fn save(&self, bundle: &LocaleBundle) -> Result<PathBuf, TranslationError> {
        let path = self.bundle_path(&bundle.lang)?;
        std::fs::create_dir_all(&self.cache_dir)?;
        let data = serde_json::to_string_pretty(bundle)?;
        std::fs::write(&path, data)?;
        Ok(path)
    }

    /// Merges any cached override bundle on top of the built-in locale bundle (if available).
    pub fn merge_with_builtin(&self, lang: &str) -> Result<Option<LocaleBundle>, TranslationError> {
        let builtin = builtin_locale_bundle(lang);
        let cached = self.load(lang)?;

        match (builtin, cached) {
            (None, None) => Ok(None),
            (Some(b), None) => Ok(Some(b)),
            (None, Some(c)) => Ok(Some(c)),
            (Some(mut b), Some(c)) => {
                let mut merged: BTreeMap<String, String> = b.strings;
                merged.extend(c.strings);
                b.strings = merged;
                Ok(Some(b))
            }
        }
    }
}
