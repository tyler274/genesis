//! Calibre 9.17 typed preferences bundle persisted in `preferences` via SeaORM 2.0,
//! plus plugboard evaluation, secret masking, stored-template evaluation, and custom-column deletion.

use std::collections::BTreeMap;

use regex::Regex;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, Statement, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::calibre_parity_ext::eval_calibre_template;
use crate::entities::custom_columns;
use crate::error::{Error, Result};
use crate::library::{BookRecord, Library};

/// Key under which the typed [`CalibrePreferencesBundle`] JSON document is persisted
/// in Calibre's `preferences` table.
pub const PREFS_BUNDLE_KEY: &str = "calibre_rs_preferences_v1";

/// Sentinel returned in place of stored SMTP passwords in API responses.
/// Passing this sentinel back on `PUT` preserves the previously persisted secret.
pub const MASKED_SECRET: &str = "********";

const MAX_STORED_TEMPLATE_DEPTH: usize = 8;

/// Duplicate / automerge behavior when adding books to the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutomergePolicy {
    #[default]
    Ignore,
    Overwrite,
    NewRecord,
}

/// Metadata management strategy when sending books to a connected device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MetadataManagement {
    #[default]
    Manual,
    Automatic,
}

/// Target device page setup profile used during e-book conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PageSetupProfile {
    #[default]
    Default,
    Kindle,
    Kobo,
    Ipad,
    Tablet,
}

/// Comparison operator for column coloring and icon rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ColorRuleOperator {
    #[default]
    Equals,
    NotEquals,
    Contains,
    StartsWith,
    EndsWith,
    GreaterThan,
    LessThan,
    IsEmpty,
    NotEmpty,
    Regex,
}

/// Preferences governing how new books are added and tagged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AddingPreferences {
    pub automerge_policy: AutomergePolicy,
    pub filename_regex: String,
    pub auto_add_tags: Vec<String>,
    pub read_metadata_from_file: bool,
}

impl Default for AddingPreferences {
    fn default() -> Self {
        Self {
            automerge_policy: AutomergePolicy::Ignore,
            filename_regex: r"^(?P<title>.+) - (?P<author>[^_]+)$".to_string(),
            auto_add_tags: Vec::new(),
            read_metadata_from_file: true,
        }
    }
}

/// Preferences governing Save-to-Disk export layout and sidecars.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavingPreferences {
    pub save_template: String,
    pub ascii_filenames: bool,
    pub write_opf_sidecar: bool,
    pub save_cover_separately: bool,
    pub replace_whitespace: bool,
}

impl Default for SavingPreferences {
    fn default() -> Self {
        Self {
            save_template: "{author_sort}/{title}/{title} - {authors}".to_string(),
            ascii_filenames: false,
            write_opf_sidecar: true,
            save_cover_separately: true,
            replace_whitespace: false,
        }
    }
}

/// Preferences governing Send-to-Device exports and metadata sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SendingPreferences {
    pub device_save_template: String,
    pub metadata_management: MetadataManagement,
}

impl Default for SendingPreferences {
    fn default() -> Self {
        Self {
            device_save_template: "{author_sort}/{title} - {authors}".to_string(),
            metadata_management: MetadataManagement::Manual,
        }
    }
}

/// Default conversion options applied to new conversion jobs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConversionPreferences {
    pub default_output_format: String,
    pub base_font_size: f64,
    pub smarten_punctuation: bool,
    pub heuristic_processing: bool,
    pub page_setup_profile: PageSetupProfile,
    pub extra_css: String,
}

impl Default for ConversionPreferences {
    fn default() -> Self {
        Self {
            default_output_format: "EPUB".to_string(),
            base_font_size: 12.0,
            smarten_punctuation: false,
            heuristic_processing: false,
            page_setup_profile: PageSetupProfile::Default,
            extra_css: String::new(),
        }
    }
}

/// Metadata plugboard rule rewriting a destination field for a target format/device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlugboardRule {
    pub format: String,
    pub device: String,
    pub source_template: String,
    pub destination_field: String,
}

/// Conditional column coloring / icon rule for the library table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnColorRule {
    pub id: String,
    pub column: String,
    pub condition_field: String,
    pub operator: ColorRuleOperator,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub color_hex: String,
    #[serde(default)]
    pub icon_name: Option<String>,
}

/// Library table column visibility and pixel width configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisibleColumnConfig {
    pub key: String,
    pub width: u32,
    #[serde(default = "default_true")]
    pub visible: bool,
}

fn default_true() -> bool {
    true
}

fn default_visible_columns() -> Vec<VisibleColumnConfig> {
    vec![
        VisibleColumnConfig {
            key: "title".to_string(),
            width: 280,
            visible: true,
        },
        VisibleColumnConfig {
            key: "authors".to_string(),
            width: 200,
            visible: true,
        },
        VisibleColumnConfig {
            key: "series".to_string(),
            width: 160,
            visible: true,
        },
        VisibleColumnConfig {
            key: "rating".to_string(),
            width: 96,
            visible: true,
        },
        VisibleColumnConfig {
            key: "tags".to_string(),
            width: 180,
            visible: true,
        },
        VisibleColumnConfig {
            key: "formats".to_string(),
            width: 110,
            visible: true,
        },
        VisibleColumnConfig {
            key: "publisher".to_string(),
            width: 140,
            visible: true,
        },
        VisibleColumnConfig {
            key: "pubdate".to_string(),
            width: 110,
            visible: true,
        },
        VisibleColumnConfig {
            key: "timestamp".to_string(),
            width: 120,
            visible: true,
        },
    ]
}

fn default_tweaks() -> BTreeMap<String, Value> {
    let mut map = BTreeMap::new();
    map.insert(
        "title_series_sorting".to_string(),
        Value::String("library_order".to_string()),
    );
    map.insert(
        "author_sort_copy_method".to_string(),
        Value::String("invert".to_string()),
    );
    map.insert(
        "per_language_title_sort_articles".to_string(),
        serde_json::json!({ "eng": ["the", "a", "an"] }),
    );
    map.insert(
        "default_sort_column".to_string(),
        Value::String("timestamp".to_string()),
    );
    map.insert("highlight_search_matches".to_string(), Value::Bool(true));
    map.insert(
        "save_template_title_series_sorting".to_string(),
        Value::String("library_order".to_string()),
    );
    map.insert(
        "use_roman_numerals_for_series_number".to_string(),
        Value::Bool(false),
    );
    map
}

/// SMTP delivery profile. Direct passwords are NEVER echoed by [`mask_email_secrets`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmailProfile {
    pub id: String,
    pub name: String,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub use_tls: bool,
    pub username: Option<String>,
    /// Optional environment variable name storing the SMTP password (e.g. `SMTP_PASSWORD`).
    pub password_env: Option<String>,
    /// Optional direct password. Persisted if supplied, always masked on read via [`mask_email_secrets`].
    pub password: Option<String>,
    /// Indicates whether a direct password is stored (computed cleanly on mask/merge).
    pub has_password: bool,
    pub from_address: String,
    pub recipients: Vec<String>,
}

impl Default for EmailProfile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            smtp_host: String::new(),
            smtp_port: 587,
            use_tls: true,
            username: None,
            password_env: None,
            password: None,
            has_password: false,
            from_address: String::new(),
            recipients: Vec::new(),
        }
    }
}

/// Collection of SMTP delivery profiles for emailing books to e-readers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct EmailDeliveryPreferences {
    pub default_profile: Option<String>,
    pub profiles: Vec<EmailProfile>,
}

/// Priority/enablement entry for a metadata download source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataSourceConfig {
    pub id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub priority: u32,
}

fn default_metadata_sources() -> Vec<MetadataSourceConfig> {
    vec![
        MetadataSourceConfig {
            id: "ollama_qwen4".to_string(),
            enabled: true,
            priority: 1,
        },
        MetadataSourceConfig {
            id: "openlibrary".to_string(),
            enabled: true,
            priority: 2,
        },
        MetadataSourceConfig {
            id: "google_books".to_string(),
            enabled: true,
            priority: 3,
        },
        MetadataSourceConfig {
            id: "amazon_isbn".to_string(),
            enabled: true,
            priority: 4,
        },
    ]
}

/// Complete Calibre 9.17 configurability preferences bundle stored in `preferences`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalibrePreferencesBundle {
    pub adding: AddingPreferences,
    pub saving: SavingPreferences,
    pub sending: SendingPreferences,
    pub conversion: ConversionPreferences,
    pub plugboards: Vec<PlugboardRule>,
    pub coloring_rules: Vec<ColumnColorRule>,
    pub visible_columns: Vec<VisibleColumnConfig>,
    pub keyboard_shortcuts: BTreeMap<String, String>,
    pub tweaks: BTreeMap<String, Value>,
    pub stored_templates: BTreeMap<String, String>,
    pub email_delivery: EmailDeliveryPreferences,
    pub metadata_sources: Vec<MetadataSourceConfig>,
}

impl Default for CalibrePreferencesBundle {
    fn default() -> Self {
        Self {
            adding: AddingPreferences::default(),
            saving: SavingPreferences::default(),
            sending: SendingPreferences::default(),
            conversion: ConversionPreferences::default(),
            plugboards: Vec::new(),
            coloring_rules: Vec::new(),
            visible_columns: default_visible_columns(),
            keyboard_shortcuts: BTreeMap::new(),
            tweaks: default_tweaks(),
            stored_templates: BTreeMap::new(),
            email_delivery: EmailDeliveryPreferences::default(),
            metadata_sources: default_metadata_sources(),
        }
    }
}

fn is_valid_hex_color(hex: &str) -> bool {
    let Some(digits) = hex.strip_prefix('#') else {
        return false;
    };
    matches!(digits.len(), 3 | 6 | 8) && digits.chars().all(|c| c.is_ascii_hexdigit())
}

/// Validate a [`CalibrePreferencesBundle`] before persisting.
pub fn validate_preferences_bundle(bundle: &CalibrePreferencesBundle) -> Result<()> {
    let rx = bundle.adding.filename_regex.trim();
    if !rx.is_empty() {
        Regex::new(rx).map_err(|e| {
            Error::InvalidInput(format!("invalid adding.filename_regex '{rx}': {e}"))
        })?;
    }
    if !bundle.conversion.base_font_size.is_finite() || bundle.conversion.base_font_size <= 0.0 {
        return Err(Error::InvalidInput(
            "conversion.base_font_size must be a positive finite number".to_string(),
        ));
    }
    for (idx, rule) in bundle.plugboards.iter().enumerate() {
        if rule.destination_field.trim().is_empty() {
            return Err(Error::InvalidInput(format!(
                "plugboards[{idx}].destination_field cannot be empty"
            )));
        }
    }
    for (idx, rule) in bundle.coloring_rules.iter().enumerate() {
        let color = rule.color_hex.trim();
        if !color.is_empty() && !is_valid_hex_color(color) {
            return Err(Error::InvalidInput(format!(
                "coloring_rules[{idx}].color_hex '{color}' must be #RGB, #RRGGBB, or #RRGGBBAA"
            )));
        }
    }
    for (idx, col) in bundle.visible_columns.iter().enumerate() {
        if col.key.trim().is_empty() {
            return Err(Error::InvalidInput(format!(
                "visible_columns[{idx}].key cannot be empty"
            )));
        }
    }
    for (idx, profile) in bundle.email_delivery.profiles.iter().enumerate() {
        if profile.smtp_port == 0 {
            return Err(Error::InvalidInput(format!(
                "email_delivery.profiles[{idx}].smtp_port must be 1..=65535"
            )));
        }
    }
    Ok(())
}

/// Return a clone of `bundle` with all SMTP passwords masked so secrets are never leaked.
pub fn mask_email_secrets(bundle: &CalibrePreferencesBundle) -> CalibrePreferencesBundle {
    let mut masked = bundle.clone();
    for profile in &mut masked.email_delivery.profiles {
        match profile.password.as_deref() {
            Some(pw) if !pw.is_empty() => {
                profile.password = Some(MASKED_SECRET.to_string());
                profile.has_password = true;
            }
            _ => {
                profile.password = None;
                profile.has_password = false;
            }
        }
    }
    masked
}

/// Load the typed preferences bundle from Calibre's `preferences` table via SeaORM.
/// Returns [`CalibrePreferencesBundle::default()`] if no bundle has been saved yet.
pub async fn load_preferences_bundle(lib: &Library) -> Result<CalibrePreferencesBundle> {
    let Some(raw) = lib.get_preference(PREFS_BUNDLE_KEY).await? else {
        return Ok(CalibrePreferencesBundle::default());
    };
    let mut bundle: CalibrePreferencesBundle = serde_json::from_str(&raw)?;
    for profile in &mut bundle.email_delivery.profiles {
        profile.has_password = profile.password.as_deref().is_some_and(|pw| !pw.is_empty());
    }
    Ok(bundle)
}

/// Validate and persist `bundle` into Calibre's `preferences` table via SeaORM.
pub async fn save_preferences_bundle(
    lib: &Library,
    bundle: &CalibrePreferencesBundle,
) -> Result<()> {
    validate_preferences_bundle(bundle)?;
    let mut normalized = bundle.clone();
    for profile in &mut normalized.email_delivery.profiles {
        match profile.password.as_deref() {
            Some(pw) if !pw.is_empty() => {
                profile.has_password = true;
            }
            _ => {
                profile.password = None;
                profile.has_password = false;
            }
        }
    }
    let json = serde_json::to_string(&normalized)?;
    lib.set_preference(PREFS_BUNDLE_KEY, &json).await
}

/// Reset preferences in `preferences` to [`CalibrePreferencesBundle::default()`] and return it.
pub async fn reset_preferences_bundle(lib: &Library) -> Result<CalibrePreferencesBundle> {
    let defaults = CalibrePreferencesBundle::default();
    save_preferences_bundle(lib, &defaults).await?;
    Ok(defaults)
}

fn deep_merge_json(target: &mut Value, patch: &Value, remove_nulls: bool) {
    match (target, patch) {
        (Value::Object(dst), Value::Object(src)) => {
            for (k, v) in src {
                if remove_nulls && v.is_null() {
                    dst.remove(k);
                    continue;
                }
                if let Some(existing) = dst.get_mut(k) {
                    if existing.is_object() && v.is_object() {
                        deep_merge_json(existing, v, remove_nulls);
                    } else {
                        *existing = v.clone();
                    }
                } else {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
        (dst, src) => {
            *dst = src.clone();
        }
    }
}

/// Merge a full or partial JSON patch into `current`, preserving stored email passwords
/// when an incoming profile omits `password` or passes [`MASKED_SECRET`].
pub fn merge_preferences_patch(
    current: &CalibrePreferencesBundle,
    patch: &Value,
) -> Result<CalibrePreferencesBundle> {
    let patch_obj = patch.as_object().ok_or_else(|| {
        Error::InvalidInput("preferences patch must be a JSON object".to_string())
    })?;

    let mut base = serde_json::to_value(current)?;
    let existing_passwords: BTreeMap<String, Option<String>> = current
        .email_delivery
        .profiles
        .iter()
        .map(|p| (p.id.clone(), p.password.clone()))
        .collect();

    if let Some(base_obj) = base.as_object_mut() {
        for (key, val) in patch_obj {
            // For map-like top-level tables, null values remove individual keys.
            let is_map_field = matches!(
                key.as_str(),
                "tweaks" | "keyboard_shortcuts" | "stored_templates"
            );
            if key == "email_delivery" {
                merge_email_delivery_field(base_obj, val, &existing_passwords);
                continue;
            }
            if let Some(existing) = base_obj.get_mut(key) {
                if existing.is_object() && val.is_object() {
                    deep_merge_json(existing, val, is_map_field);
                } else {
                    *existing = val.clone();
                }
            } else {
                base_obj.insert(key.clone(), val.clone());
            }
        }
    }

    let mut merged: CalibrePreferencesBundle = serde_json::from_value(base)
        .map_err(|e| Error::InvalidInput(format!("invalid preferences patch: {e}")))?;

    for profile in &mut merged.email_delivery.profiles {
        match profile.password.as_deref() {
            Some(pw) if !pw.is_empty() => {
                profile.has_password = true;
            }
            _ => {
                profile.password = None;
                profile.has_password = false;
            }
        }
    }

    validate_preferences_bundle(&merged)?;
    Ok(merged)
}

fn merge_email_delivery_field(
    base_obj: &mut Map<String, Value>,
    val: &Value,
    existing_passwords: &BTreeMap<String, Option<String>>,
) {
    let Some(email_patch) = val.as_object() else {
        base_obj.insert("email_delivery".to_string(), val.clone());
        return;
    };

    let target = base_obj
        .entry("email_delivery".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(target_obj) = target.as_object_mut() else {
        *target = val.clone();
        return;
    };

    for (k, v) in email_patch {
        if k != "profiles" {
            target_obj.insert(k.clone(), v.clone());
            continue;
        }
        let Some(profiles_arr) = v.as_array() else {
            target_obj.insert(k.clone(), v.clone());
            continue;
        };
        let mut reconciled = Vec::with_capacity(profiles_arr.len());
        for entry in profiles_arr {
            let mut profile_val = entry.clone();
            if let Some(p_obj) = profile_val.as_object_mut() {
                let id = p_obj
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let prev_pw = existing_passwords.get(&id).and_then(|o| o.clone());
                match p_obj.get("password") {
                    // Explicit null or empty string clears stored password.
                    Some(Value::Null) => {
                        p_obj.insert("password".to_string(), Value::Null);
                    }
                    Some(Value::String(s)) if s.is_empty() => {
                        p_obj.insert("password".to_string(), Value::Null);
                    }
                    // Masked sentinel preserves the previously stored secret.
                    Some(Value::String(s)) if s == MASKED_SECRET => {
                        p_obj.insert(
                            "password".to_string(),
                            prev_pw.map(Value::String).unwrap_or(Value::Null),
                        );
                    }
                    // Omitting password preserves any previously stored secret for that profile id.
                    None => {
                        if let Some(pw) = prev_pw {
                            p_obj.insert("password".to_string(), Value::String(pw));
                        }
                    }
                    // New plaintext password supplied.
                    Some(_) => {}
                }
            }
            reconciled.push(profile_val);
        }
        target_obj.insert("profiles".to_string(), Value::Array(reconciled));
    }
}

fn rule_target_matches(rule_target: &str, actual: &str) -> bool {
    let rt = rule_target.trim();
    if rt.is_empty() || rt == "*" || rt.eq_ignore_ascii_case("any") {
        return true;
    }
    rt.eq_ignore_ascii_case(actual.trim())
}

/// Apply ordered Calibre metadata plugboard rules matching `(format, device)` against a book.
/// Returns a transformed clone of `book`, reusing [`eval_calibre_template`].
pub fn apply_plugboards(
    book: &BookRecord,
    format: &str,
    device: &str,
    rules: &[PlugboardRule],
) -> BookRecord {
    let mut out = book.clone();
    for rule in rules {
        if !rule_target_matches(&rule.format, format) || !rule_target_matches(&rule.device, device)
        {
            continue;
        }
        let rendered = eval_calibre_template(&rule.source_template, &out);
        set_plugboard_field(&mut out, &rule.destination_field, &rendered);
    }
    out
}

/// Return how many rules in `rules` match `(format, device)`.
pub fn count_matching_plugboards(format: &str, device: &str, rules: &[PlugboardRule]) -> usize {
    rules
        .iter()
        .filter(|r| rule_target_matches(&r.format, format) && rule_target_matches(&r.device, device))
        .count()
}

fn set_plugboard_field(book: &mut BookRecord, dest: &str, value: &str) {
    let trimmed = value.trim();
    match dest.trim().to_ascii_lowercase().as_str() {
        "title" => book.title = trimmed.to_string(),
        "title_sort" | "sort" => {
            book.sort = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        "authors" | "author" => {
            let authors: Vec<String> = trimmed
                .split(['&', ';'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            book.authors = authors;
        }
        "author_sort" => {
            book.author_sort = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        "tags" | "tag" => {
            book.tags = trimmed
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
        }
        "series" => {
            book.series = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        "series_index" => {
            if let Ok(idx) = trimmed.parse::<f64>()
                && idx.is_finite()
            {
                book.series_index = idx;
            }
        }
        "publisher" => {
            book.publisher = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        "comments" => {
            book.comments = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        "languages" | "language" => {
            book.languages = trimmed
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
        }
        "rating" => {
            if trimmed.is_empty() {
                book.rating = None;
            } else if let Ok(r) = trimmed.parse::<i64>() {
                book.rating = Some(r);
            }
        }
        "pubdate" => {
            book.pubdate = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        "identifiers" => {
            let mut map = BTreeMap::new();
            for pair in trimmed.split(',') {
                if let Some((k, v)) = pair.split_once(':') {
                    let k = k.trim();
                    let v = v.trim();
                    if !k.is_empty() && !v.is_empty() {
                        map.insert(k.to_string(), v.to_string());
                    }
                }
            }
            book.identifiers = map;
        }
        _ => {}
    }
}

/// Evaluate a Calibre template against `book` with reusable `stored_templates`.
/// Supports `{@name}` and `{stored:name}` references (cycle-safe up to depth 8)
/// and delegates all standard/program formatting to [`eval_calibre_template`].
pub fn eval_template_with_stored(
    template: &str,
    book: &BookRecord,
    stored_templates: &BTreeMap<String, String>,
) -> String {
    eval_template_with_stored_inner(template, book, stored_templates, 0)
}

fn eval_template_with_stored_inner(
    template: &str,
    book: &BookRecord,
    stored_templates: &BTreeMap<String, String>,
    depth: usize,
) -> String {
    if depth > MAX_STORED_TEMPLATE_DEPTH || stored_templates.is_empty() {
        return eval_calibre_template(template, book);
    }

    let trimmed = template.trim();
    if let Some(program) = trimmed.strip_prefix("program:") {
        let expanded = expand_program_stored_calls(program, book, stored_templates, depth);
        return eval_calibre_template(&format!("program:{expanded}"), book);
    }

    let mut expanded = String::with_capacity(template.len());
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            if i + 1 < chars.len() && chars[i + 1] == '{' {
                expanded.push('{');
                expanded.push('{');
                i += 2;
                continue;
            }
            if let Some(end) = find_matching_brace(&chars, i) {
                let inner: String = chars[i + 1..end].iter().collect();
                let inner_trim = inner.trim();
                let stored_name = inner_trim
                    .strip_prefix('@')
                    .or_else(|| inner_trim.strip_prefix("stored:"))
                    .map(str::trim);
                if let Some(name) = stored_name
                    && let Some(def) = stored_templates.get(name)
                {
                    let rendered =
                        eval_template_with_stored_inner(def, book, stored_templates, depth + 1);
                    // Escape literal braces so the outer eval_calibre_template pass preserves them.
                    expanded.push_str(&rendered.replace('{', "{{").replace('}', "}}"));
                    i = end + 1;
                    continue;
                }
                expanded.push('{');
                expanded.push_str(&inner);
                expanded.push('}');
                i = end + 1;
                continue;
            }
        }
        expanded.push(chars[i]);
        i += 1;
    }

    eval_calibre_template(&expanded, book)
}

fn expand_program_stored_calls(
    program: &str,
    book: &BookRecord,
    stored_templates: &BTreeMap<String, String>,
    depth: usize,
) -> String {
    let re = Regex::new(r#"stored\(\s*["']([^"']+)["']\s*\)"#).expect("valid static regex");
    re.replace_all(program, |caps: &regex::Captures<'_>| {
        let name = caps[1].trim();
        let rendered = stored_templates
            .get(name)
            .map(|def| eval_template_with_stored_inner(def, book, stored_templates, depth + 1))
            .unwrap_or_default();
        let escaped = rendered.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    })
    .into_owned()
}

fn find_matching_brace(chars: &[char], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, &ch) in chars.iter().enumerate().skip(start) {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

/// Delete a Calibre custom column (by label, with or without leading `#`) and drop its
/// backing SQLite value/link tables (and triggers/indexes). Returns `true` if it existed.
pub async fn delete_custom_column(lib: &Library, label: &str) -> Result<bool> {
    let clean = label.trim().trim_start_matches('#');
    if clean.is_empty() {
        return Err(Error::InvalidInput(
            "custom column label cannot be empty".to_string(),
        ));
    }

    let txn = lib.db().begin().await?;
    let Some(model) = custom_columns::Entity::find()
        .filter(custom_columns::Column::Label.eq(clean))
        .one(&txn)
        .await?
    else {
        return Ok(false);
    };

    if model.normalized {
        let link_tbl = format!("books_custom_column_{}_link", model.id);
        txn.execute_raw(Statement::from_string(
            DbBackend::Sqlite,
            format!("DROP TABLE IF EXISTS {link_tbl}"),
        ))
        .await?;
    }
    let val_tbl = format!("custom_column_{}", model.id);
    txn.execute_raw(Statement::from_string(
        DbBackend::Sqlite,
        format!("DROP TABLE IF EXISTS {val_tbl}"),
    ))
    .await?;

    custom_columns::Entity::delete_by_id(model.id)
        .exec(&txn)
        .await?;
    txn.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::NewBook;
    use tempfile::TempDir;

    fn sample_book() -> BookRecord {
        let mut identifiers = BTreeMap::new();
        identifiers.insert("isbn".to_string(), "9780441172719".to_string());
        BookRecord {
            id: 42,
            title: "Dune".to_string(),
            sort: Some("Dune".to_string()),
            authors: vec!["Frank Herbert".to_string()],
            author_sort: Some("Herbert, Frank".to_string()),
            tags: vec!["Sci-Fi".to_string(), "Classic".to_string()],
            series: Some("Dune Chronicles".to_string()),
            series_index: 1.0,
            publisher: Some("Chilton Books".to_string()),
            comments: Some("Arrakis awaits.".to_string()),
            rating: Some(10),
            languages: vec!["eng".to_string()],
            identifiers,
            formats: Vec::new(),
            path: "Frank Herbert/Dune (42)".to_string(),
            uuid: Some("uuid-42".to_string()),
            timestamp: Some("2026-01-01T00:00:00+00:00".to_string()),
            pubdate: Some("1965-08-01T00:00:00+00:00".to_string()),
            last_modified: "2026-01-02T00:00:00+00:00".to_string(),
            has_cover: true,
        }
    }

    #[tokio::test]
    async fn preferences_roundtrip_patch_and_reset() {
        let tmp = TempDir::new().unwrap();
        let lib = Library::create(tmp.path().join("lib")).await.unwrap();

        let defaults = load_preferences_bundle(&lib).await.unwrap();
        assert_eq!(defaults.adding.automerge_policy, AutomergePolicy::Ignore);
        assert_eq!(
            defaults.saving.save_template,
            "{author_sort}/{title}/{title} - {authors}"
        );
        assert_eq!(defaults.metadata_sources.len(), 4);
        assert_eq!(defaults.metadata_sources[0].id, "ollama_qwen4");

        let patch = serde_json::json!({
            "adding": { "automerge_policy": "overwrite", "auto_add_tags": ["Inbox"] },
            "saving": { "ascii_filenames": true },
            "conversion": { "page_setup_profile": "kobo", "base_font_size": 11.5 },
            "keyboard_shortcuts": { "open_prefs": "Ctrl+," },
            "tweaks": { "default_sort_column": "author_sort", "highlight_search_matches": false },
            "stored_templates": { "series_tag": "{series} #{series_index:0>2s}" },
            "email_delivery": {
                "default_profile": "kindle",
                "profiles": [{
                    "id": "kindle",
                    "name": "My Kindle",
                    "smtp_host": "smtp.example.com",
                    "smtp_port": 587,
                    "use_tls": true,
                    "username": "user@example.com",
                    "password_env": "KINDLE_SMTP_PASS",
                    "password": "super-secret-value",
                    "from_address": "me@example.com",
                    "recipients": ["reader@kindle.com"]
                }]
            }
        });

        let merged = merge_preferences_patch(&defaults, &patch).unwrap();
        save_preferences_bundle(&lib, &merged).await.unwrap();

        let loaded = load_preferences_bundle(&lib).await.unwrap();
        assert_eq!(loaded.adding.automerge_policy, AutomergePolicy::Overwrite);
        assert_eq!(loaded.adding.auto_add_tags, vec!["Inbox"]);
        assert!(loaded.adding.read_metadata_from_file);
        assert!(loaded.saving.ascii_filenames);
        assert_eq!(
            loaded.saving.save_template,
            "{author_sort}/{title}/{title} - {authors}"
        );
        assert_eq!(loaded.conversion.page_setup_profile, PageSetupProfile::Kobo);
        assert_eq!(loaded.conversion.base_font_size, 11.5);
        assert_eq!(
            loaded.keyboard_shortcuts.get("open_prefs").map(String::as_str),
            Some("Ctrl+,")
        );
        assert_eq!(
            loaded.tweaks.get("default_sort_column").and_then(|v| v.as_str()),
            Some("author_sort")
        );
        assert_eq!(
            loaded.email_delivery.profiles[0].password.as_deref(),
            Some("super-secret-value")
        );
        assert!(loaded.email_delivery.profiles[0].has_password);

        // Masking must never echo raw password.
        let masked = mask_email_secrets(&loaded);
        assert_eq!(
            masked.email_delivery.profiles[0].password.as_deref(),
            Some(MASKED_SECRET)
        );
        assert_eq!(
            masked.email_delivery.profiles[0].password_env.as_deref(),
            Some("KINDLE_SMTP_PASS")
        );
        assert!(masked.email_delivery.profiles[0].has_password);

        // Updating profile with masked sentinel preserves existing password.
        let preserve_patch = serde_json::json!({
            "email_delivery": {
                "profiles": [{
                    "id": "kindle",
                    "name": "My Kindle Renamed",
                    "smtp_host": "smtp.example.com",
                    "smtp_port": 465,
                    "use_tls": true,
                    "password": MASKED_SECRET,
                    "from_address": "me@example.com",
                    "recipients": ["reader@kindle.com"]
                }]
            },
            "tweaks": { "highlight_search_matches": null }
        });
        let updated = merge_preferences_patch(&loaded, &preserve_patch).unwrap();
        assert_eq!(
            updated.email_delivery.profiles[0].password.as_deref(),
            Some("super-secret-value")
        );
        assert_eq!(updated.email_delivery.profiles[0].smtp_port, 465);
        assert!(!updated.tweaks.contains_key("highlight_search_matches"));

        // Reset restores defaults.
        let reset = reset_preferences_bundle(&lib).await.unwrap();
        assert_eq!(reset, defaults);
    }

    #[test]
    fn validation_rejects_bad_regex_color_and_port() {
        let mut b = CalibrePreferencesBundle::default();
        b.adding.filename_regex = "[unclosed".to_string();
        assert!(validate_preferences_bundle(&b).is_err());

        let mut b = CalibrePreferencesBundle::default();
        b.coloring_rules.push(ColumnColorRule {
            id: "r1".to_string(),
            column: "title".to_string(),
            condition_field: "tags".to_string(),
            operator: ColorRuleOperator::Contains,
            value: "Fav".to_string(),
            color_hex: "not-a-color".to_string(),
            icon_name: None,
        });
        assert!(validate_preferences_bundle(&b).is_err());

        let mut b = CalibrePreferencesBundle::default();
        b.email_delivery.profiles.push(EmailProfile {
            id: "bad".to_string(),
            smtp_port: 0,
            ..Default::default()
        });
        assert!(validate_preferences_bundle(&b).is_err());
    }

    #[test]
    fn plugboards_apply_in_order_and_filter_by_format_device() {
        let book = sample_book();
        let rules = vec![
            PlugboardRule {
                format: "EPUB".to_string(),
                device: "KINDLE".to_string(),
                source_template: "{series} {series_index:0>2s} - {title}".to_string(),
                destination_field: "title".to_string(),
            },
            PlugboardRule {
                format: "AZW3".to_string(),
                device: "KINDLE".to_string(),
                source_template: "WRONG FORMAT".to_string(),
                destination_field: "title".to_string(),
            },
            PlugboardRule {
                format: "any".to_string(),
                device: "*".to_string(),
                source_template: "{tags}, OnDevice".to_string(),
                destination_field: "tags".to_string(),
            },
        ];

        assert_eq!(count_matching_plugboards("epub", "kindle", &rules), 2);
        let out = apply_plugboards(&book, "epub", "kindle", &rules);
        assert_eq!(out.title, "Dune Chronicles 01 - Dune");
        assert_eq!(out.tags, vec!["Sci-Fi", "Classic", "OnDevice"]);
        // Original book is unchanged.
        assert_eq!(book.title, "Dune");
    }

    #[test]
    fn stored_templates_expand_and_guard_cycles() {
        let book = sample_book();
        let mut stored = BTreeMap::new();
        stored.insert("badge".to_string(), "[{series} #{series_index:0>2s}]".to_string());
        stored.insert("loop_a".to_string(), "{@loop_b}".to_string());
        stored.insert("loop_b".to_string(), "{@loop_a}".to_string());

        assert_eq!(
            eval_template_with_stored("{@badge} {title}", &book, &stored),
            "[Dune Chronicles #01] Dune"
        );
        assert_eq!(
            eval_template_with_stored(
                r#"program:strcat(stored("badge"), " :: ", field("title"))"#,
                &book,
                &stored
            ),
            "[Dune Chronicles #01] :: Dune"
        );
        // Must terminate cleanly on recursive cycle.
        let _ = eval_template_with_stored("{@loop_a}", &book, &stored);
    }

    #[tokio::test]
    async fn delete_custom_column_removes_normalized_and_direct_columns() {
        let tmp = TempDir::new().unwrap();
        let lib = Library::create(tmp.path().join("lib")).await.unwrap();
        let book = lib.add_book(NewBook::new("Test Book")).await.unwrap();

        lib.create_custom_column("shelf", "Shelf", "text", false, None)
            .await
            .unwrap();
        lib.set_custom_value(
            book.id,
            "shelf",
            crate::custom_columns::CustomColumnValue::Text("A1".to_string()),
        )
        .await
        .unwrap();
        lib.create_custom_column("read_flag", "Read", "bool", false, None)
            .await
            .unwrap();

        assert!(delete_custom_column(&lib, "#shelf").await.unwrap());
        assert!(delete_custom_column(&lib, "read_flag").await.unwrap());
        assert!(!delete_custom_column(&lib, "shelf").await.unwrap());
        assert!(lib.list_custom_columns().await.unwrap().is_empty());
    }
}
