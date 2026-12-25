//! Global multilingual languages, UI locale bundles, script analysis, and Gemini translation API.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use calibre_i18n::{
    DEFAULT_GEMINI_MODEL, GeminiTranslator, LanguageSpec, LocaleBundleCache,
    RECOMMENDED_GEMINI_TRANSLATION_MODELS, ScriptAnalysis, TextDirection, TranslationBackend,
    TranslationError, TranslationRequest, TranslationResponse, WORLD_LANGUAGES, analyze_script,
    builtin_locale_bundle, global_population_coverage_pct, lookup_language,
};
use serde::{Deserialize, Serialize};

use crate::{ApiError, AppState};

#[derive(Debug, Serialize)]
pub struct LanguagesListResponse {
    pub total: usize,
    pub population_coverage_pct: f32,
    pub recommended_models: &'static [&'static str],
    pub default_model: &'static str,
    pub languages: &'static [LanguageSpec],
}

#[derive(Debug, Serialize)]
pub struct LocaleBundleResponse {
    pub lang: String,
    pub direction: TextDirection,
    pub source: &'static str,
    pub strings: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
pub struct TranslatePassageRequest {
    pub text: String,
    #[serde(default)]
    pub source_lang: Option<String>,
    pub target_lang: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub include_furigana: bool,
    #[serde(default)]
    pub include_vocalization: bool,
    #[serde(default)]
    pub preserve_cantillation: bool,
    #[serde(default)]
    pub preserve_tones: bool,
    #[serde(default)]
    pub context: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AnalyzeScriptRequest {
    pub text: String,
}

/// Holds optional injected translation backend (for offline tests/custom hosts).
#[derive(Clone, Default)]
pub struct I18nState {
    pub translator: Option<Arc<dyn TranslationBackend>>,
}

impl I18nState {
    pub fn new() -> Self {
        Self { translator: None }
    }

    pub fn with_translator(translator: Arc<dyn TranslationBackend>) -> Self {
        Self {
            translator: Some(translator),
        }
    }
}

fn map_translation_err(err: TranslationError) -> ApiError {
    match err {
        TranslationError::MissingApiKey(var) => ApiError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: format!(
                "translation unavailable: environment variable {var} is not configured (default model: {DEFAULT_GEMINI_MODEL})"
            ),
        },
        TranslationError::InvalidLocaleCode(code) => {
            ApiError::bad_request(format!("invalid locale code: {code}"))
        }
        TranslationError::ProviderStatus { status, body } => ApiError {
            status: StatusCode::BAD_GATEWAY,
            message: format!("translation provider returned HTTP {status}: {body}"),
        },
        other => ApiError::internal(format!("translation failed: {other}")),
    }
}

fn locale_cache_dir(state: &AppState) -> PathBuf {
    state
        .state_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from(".calibre-server-state"))
        .join("locales")
}

/// `GET /api/i18n/languages` — lists all 150 world languages & recommended Gemini models.
pub async fn api_i18n_languages() -> Json<LanguagesListResponse> {
    Json(LanguagesListResponse {
        total: WORLD_LANGUAGES.len(),
        population_coverage_pct: global_population_coverage_pct(),
        recommended_models: RECOMMENDED_GEMINI_TRANSLATION_MODELS,
        default_model: DEFAULT_GEMINI_MODEL,
        languages: WORLD_LANGUAGES,
    })
}

/// `GET /api/i18n/bundle/{lang}` — returns merged builtin + disk-cached UI locale bundle.
pub async fn api_i18n_bundle(
    State(state): State<AppState>,
    AxumPath(lang): AxumPath<String>,
) -> Result<Json<LocaleBundleResponse>, ApiError> {
    let cache = LocaleBundleCache::new(locale_cache_dir(&state));
    let has_builtin = builtin_locale_bundle(&lang).is_some();
    let has_cached = cache.load(&lang).map_err(map_translation_err)?.is_some();
    let merged = cache
        .merge_with_builtin(&lang)
        .map_err(map_translation_err)?;

    let (bundle, source) = match merged {
        Some(b) if has_builtin && has_cached => (b, "builtin+cache"),
        Some(b) if has_cached => (b, "cache"),
        Some(b) => (b, "builtin"),
        None => {
            let fallback = builtin_locale_bundle("en")
                .ok_or_else(|| ApiError::internal("built-in English locale bundle missing"))?;
            (fallback, "fallback:en")
        }
    };

    let direction = lookup_language(&bundle.lang)
        .map(|l| l.direction)
        .unwrap_or(bundle.direction);

    Ok(Json(LocaleBundleResponse {
        lang: bundle.lang,
        direction,
        source,
        strings: bundle.strings,
    }))
}

/// `POST /api/books/{id}/translate` — translates a book passage using Gemini (`gemini-4-neon` default)
/// or an injected mock backend on `AppState`.
pub async fn api_translate_book_passage(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    Json(payload): Json<TranslatePassageRequest>,
) -> Result<Json<TranslationResponse>, ApiError> {
    // Verify book exists so invalid IDs return 404 consistently.
    let library = state.current_library().await;
    let _book = library.get_book(book_id).await?;

    if payload.text.trim().is_empty() {
        return Err(ApiError::bad_request("text is required"));
    }
    if payload.target_lang.trim().is_empty() {
        return Err(ApiError::bad_request("target_lang is required"));
    }

    let req = TranslationRequest {
        text: payload.text,
        source_lang: payload.source_lang,
        target_lang: payload.target_lang,
        include_furigana: payload.include_furigana,
        include_vocalization: payload.include_vocalization,
        preserve_cantillation: payload.preserve_cantillation,
        preserve_tones: payload.preserve_tones,
        context: payload.context,
    };

    let resp = if let Some(ref custom) = state.i18n.translator {
        custom.translate(&req).await.map_err(map_translation_err)?
    } else {
        let model = payload
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or(DEFAULT_GEMINI_MODEL);
        let translator = GeminiTranslator::from_env()
            .map_err(map_translation_err)?
            .with_model(model);
        translator
            .translate(&req)
            .await
            .map_err(map_translation_err)?
    };

    Ok(Json(resp))
}

/// `POST /api/i18n/analyze-script` — analyzes writing script, RTL/vertical direction, and diacritics.
pub async fn api_analyze_script(
    Json(payload): Json<AnalyzeScriptRequest>,
) -> Json<ScriptAnalysis> {
    Json(analyze_script(&payload.text))
}
