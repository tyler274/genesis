//! # calibre-i18n
//!
//! Global multilingual internationalization, script tools, native UI locales, and
//! translation backends for `calibre-rs`.
//!
//! - [`languages`]: 125+ BCP-47 world languages covering >99% of global population
//!   (WASM-safe), including Semitic, tonal, CJK/ruby/vertical, Indic, European,
//!   Turkic, Iranian, Uralic, Austronesian, African, Indigenous, and classical languages.
//! - [`script_tools`]: Pure-Rust diacritic/cantillation filtering (Hebrew te'amim &
//!   niqqud, Arabic tashkeel & Qur'anic waqf, Syriac points, Vedic svara), search
//!   normalization, Japanese furigana & Chinese pinyin/zhuyin ruby parsing/rendering,
//!   TTS phonetic flattening, and script analysis (WASM-safe).
//! - [`locales`]: 30+ hand-crafted native UI translation bundles with exact -> base
//!   subtag -> English fallback and override bundle merging (WASM-safe).
//! - [`translator`] (`feature = "native"`): Async translation trait with
//!   `GeminiTranslator` (Gemini Interactions API `/v1beta/interactions`),
//!   `OllamaTranslator` local fallback, and disk-backed `LocaleBundleCache`.

#![deny(warnings)]

pub mod languages;
pub mod locales;
pub mod script_tools;

#[cfg(feature = "native")]
pub mod translator;

pub use languages::{
    LanguageSpec, TextDirection, WORLD_LANGUAGES, WORLD_POPULATION_MILLIONS, filter_languages,
    global_population_coverage_pct, lookup_language,
};
pub use locales::{
    LocaleBundle, builtin_locale_bundle, builtin_locale_codes, lookup_ui_string,
    lookup_with_override,
};
pub use script_tools::{
    DiacriticDisplayMode, RubyDisplayMode, RubySegment, ScriptAnalysis, analyze_script,
    filter_diacritics, flatten_ruby_for_tts, normalize_for_multilingual_search, parse_ruby_text,
    render_ruby_html,
};

#[cfg(feature = "native")]
pub use translator::{
    DEFAULT_GEMINI_BASE_URL, DEFAULT_GEMINI_MODEL, DEFAULT_OLLAMA_BASE_URL, DEFAULT_OLLAMA_MODEL,
    GeminiTranslator, LocaleBundleCache, OllamaTranslator, RECOMMENDED_GEMINI_TRANSLATION_MODELS,
    TranslationBackend, TranslationError, TranslationRequest, TranslationResponse,
};
