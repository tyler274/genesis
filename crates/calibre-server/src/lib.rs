#![deny(warnings)]
//! Authenticated OPDS 1.2/2.0 content server, SeaORM sync, audiobook studio SSE API,
//! SPA static hosting, and HTTP Range streaming server for `calibre-rs`.

pub mod ai_api;
pub mod annotations_api;
pub mod auth;
pub mod auth_db;
pub mod backup_migrate_api;
pub mod comics_api;
pub mod crud_api;
pub mod i18n_api;
pub mod media_servers_api;
pub mod mihon_api;
pub mod mime;
pub mod notes_libraries_api;
pub mod opds;
pub mod parity_api;
pub mod prefs_api;
pub mod range;
pub mod research_api;
pub mod security;
pub mod studio_api;
pub mod trackers_api;
pub mod voices_api;

use std::collections::HashMap;
use std::fs;
use std::io::SeekFrom;
use std::net::{IpAddr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use anyhow::Result;
use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, Request, State};
use axum::handler::Handler as _;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use calibre_db::{BookRecord, Error as DbError, Library};
use calibre_formats::{inspect_epub_entries, parse_file, read_epub_entry};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;
use tower::ServiceExt as _;
use tower_http::services::{ServeDir, ServeFile};

use crate::ai_api::AiState;
use crate::auth_db::AuthDb;
use crate::i18n_api::I18nState;
use crate::mime::{
    PathValidationError, mime_for_format, resolve_safe_asset_path, safe_download_filename,
    validate_format_token, validate_relative_book_dir,
};
use crate::notes_libraries_api::{LibraryEntry, load_recent_libraries};
use crate::opds::{
    ATOM_CONTENT_TYPE, OPDS2_CONTENT_TYPE, build_opds2_books, build_opds2_root,
    opds1_search_href, opds2_books_href, render_opds1_acquisition, render_opds1_root,
};
use crate::range::parse_byte_range;
use crate::research_api::ResearchState;
use crate::studio_api::StudioManager;

/// Configuration for running `calibre-server-rs`.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub host: IpAddr,
    pub port: u16,
    pub library_path: PathBuf,
    pub state_dir: Option<PathBuf>,
    pub catalog_title: String,
    pub auth_required: bool,
    pub web_dir: Option<PathBuf>,
    pub cookie_secure: bool,
}

/// Shared application state cloned into Axum handlers.
#[derive(Clone)]
pub struct AppState {
    pub library: Arc<Library>,
    pub active_library: Arc<tokio::sync::RwLock<Arc<Library>>>,
    pub recent_libraries: Arc<tokio::sync::RwLock<Vec<LibraryEntry>>>,
    pub state_dir: Option<PathBuf>,
    pub catalog_title: String,
    pub auth_db: Option<Arc<AuthDb>>,
    pub auth_required: bool,
    pub web_dir: Option<PathBuf>,
    pub cookie_secure: bool,
    pub studio: Arc<StudioManager>,
    pub ai: Arc<AiState>,
    pub research: Arc<ResearchState>,
    pub i18n: I18nState,
    pub parsed_books: Arc<ParsedBookCache>,
    pub epub_assets: Arc<EpubAssetCache>,
    pub comic_manifests: Arc<comics_api::ComicManifestCache>,
    pub auth_rate_limiter: Arc<security::AuthRateLimiter>,
}

impl AppState {
    pub fn new(library: Library, catalog_title: impl Into<String>) -> Self {
        let initial_entry = LibraryEntry::from_path(library.root());
        let lib = Arc::new(library);
        Self {
            active_library: Arc::new(tokio::sync::RwLock::new(lib.clone())),
            recent_libraries: Arc::new(tokio::sync::RwLock::new(vec![initial_entry])),
            library: lib,
            state_dir: None,
            catalog_title: catalog_title.into(),
            auth_db: None,
            auth_required: false,
            web_dir: None,
            cookie_secure: false,
            studio: Arc::new(StudioManager::new(None)),
            ai: Arc::new(AiState::new(None)),
            research: Arc::new(ResearchState::new()),
            i18n: I18nState::new(),
            parsed_books: Arc::new(ParsedBookCache::default()),
            epub_assets: Arc::new(EpubAssetCache::default()),
            comic_manifests: Arc::new(comics_api::ComicManifestCache::default()),
            auth_rate_limiter: Arc::new(security::AuthRateLimiter::new()),
        }
    }

    /// Returns the currently active library (reflects runtime multi-library switches).
    pub async fn current_library(&self) -> Arc<Library> {
        self.active_library.read().await.clone()
    }

    pub fn with_translator(
        mut self,
        translator: Arc<dyn calibre_i18n::TranslationBackend>,
    ) -> Self {
        self.i18n = I18nState::with_translator(translator);
        self
    }

    pub fn with_state_dir(mut self, state_dir: Option<PathBuf>) -> Self {
        self.studio = Arc::new(StudioManager::new(state_dir.clone()));
        self.ai = Arc::new(AiState::new(state_dir.clone()));
        if let Some(ref dir) = state_dir {
            let loaded = load_recent_libraries(dir, self.library.root());
            self.recent_libraries = Arc::new(tokio::sync::RwLock::new(loaded));
        }
        self.state_dir = state_dir;
        self
    }

    pub fn with_ai_state(mut self, ai: Arc<AiState>) -> Self {
        self.ai = ai;
        self
    }

    pub fn with_studio_manager(mut self, studio: Arc<StudioManager>) -> Self {
        self.studio = studio;
        self
    }

    pub fn with_research_state(mut self, research: Arc<ResearchState>) -> Self {
        self.research = research;
        self
    }

    pub fn with_auth_db(mut self, auth_db: Arc<AuthDb>) -> Self {
        self.auth_db = Some(auth_db);
        self
    }

    pub fn with_auth_required(mut self, auth_required: bool) -> Self {
        self.auth_required = auth_required;
        self
    }

    pub fn with_web_dir(mut self, web_dir: Option<PathBuf>) -> Self {
        self.web_dir = web_dir;
        self
    }

    pub fn with_cookie_secure(mut self, cookie_secure: bool) -> Self {
        self.cookie_secure = cookie_secure;
        self
    }
}

/// Builds the Axum [`Router`] with all auth, sync, studio SSE, OPDS 1.2/2.0, catalog JSON,
/// Range streaming, and optional SPA static hosting routes.
pub fn build_router(state: AppState) -> Router {
    let web_dir = state.web_dir.clone();
    let router = Router::new()
        .route("/api/health", get(api_health))
        .route("/api/auth/register", post(auth::api_auth_register))
        .route("/api/auth/login", post(auth::api_auth_login))
        .route("/api/auth/logout", post(auth::api_auth_logout))
        .route("/api/auth/me", get(auth::api_auth_me))
        .route(
            "/api/sync/position/{book_uuid}",
            get(auth::api_sync_get_positions).put(auth::api_sync_put_position),
        )
        .route("/opds", get(opds1_root))
        .route("/opds/all", get(opds1_all))
        .route("/opds/search", get(opds1_search))
        .route("/opds/v2", get(opds2_root))
        .route("/opds/v2/books", get(opds2_books))
        .route(
            "/api/books",
            get(api_list_books).post(
                crud_api::api_create_book
                    .layer(DefaultBodyLimit::max(100 * 1024 * 1024)),
            ),
        )
        .route("/api/books/bulk-edit", post(crud_api::api_bulk_edit_books))
        .route(
            "/api/books/{id}",
            get(api_get_book)
                .put(crud_api::api_update_book)
                .patch(crud_api::api_update_book)
                .delete(crud_api::api_delete_book),
        )
        .route("/api/books/{id}/restore", post(crud_api::api_restore_book))
        .route("/api/books/{id}/convert", post(crud_api::api_convert_book))
        .route("/api/books/{id}/polish", post(crud_api::api_polish_book))
        .route("/api/trash", get(crud_api::api_list_trash))
        .route("/api/notes", get(notes_libraries_api::api_list_notes))
        .route(
            "/api/notes/{category}/{item}",
            get(notes_libraries_api::api_get_note)
                .put(notes_libraries_api::api_put_note)
                .delete(notes_libraries_api::api_delete_note),
        )
        .route("/api/libraries", get(notes_libraries_api::api_list_libraries))
        .route(
            "/api/libraries/switch",
            post(notes_libraries_api::api_switch_library),
        )
        .route("/api/books/{id}/chapters", get(api_book_chapters))
        .route(
            "/api/books/{id}/chapters/{index}",
            get(api_book_chapter_content),
        )
        .route("/api/books/{id}/assets/{*path}", get(api_book_asset))
        .route("/api/books/{id}/readalong", get(api_book_readalong))
        .route(
            "/api/books/{id}/annotations",
            get(annotations_api::api_list_annotations)
                .post(annotations_api::api_create_annotation),
        )
        .route(
            "/api/books/{id}/annotations/{ann_id}",
            delete(annotations_api::api_delete_annotation),
        )
        .route(
            "/api/books/{id}/annotations/export.md",
            get(annotations_api::api_export_annotations_md),
        )
        .route("/api/books/{id}/search", get(annotations_api::api_search_book))
        .route(
            "/api/books/{id}/fictionary",
            get(annotations_api::api_fictionary_lookup),
        )
        .route("/api/books/{id}/cover", get(api_book_cover))
        .route(
            "/api/books/{id}/comic/manifest",
            get(comics_api::api_comic_manifest),
        )
        .route(
            "/api/books/{id}/comic/pages/{index}",
            get(comics_api::api_comic_page),
        )
        .route("/api/books/{id}/gaps", get(research_api::api_book_gaps))
        .route(
            "/api/books/{id}/research",
            post(research_api::api_book_research),
        )
        .route(
            "/api/books/{id}/research/apply",
            post(research_api::api_book_research_apply),
        )
        .route(
            "/api/books/{id}/cover/generate",
            post(research_api::api_book_cover_generate),
        )
        .route(
            "/api/books/{id}/cover/candidates/{candidate_id}",
            get(research_api::api_book_cover_candidate),
        )
        .route(
            "/api/books/{id}/cover/apply",
            post(research_api::api_book_cover_apply),
        )
        .route(
            "/api/library/enrich-gaps",
            post(research_api::api_library_enrich_gaps),
        )
        .merge(research_api::router())
        .route("/api/books/{id}/format/{*fmt}", get(api_book_format))
        .route(
            "/api/books/{id}/audiobook/jobs",
            post(studio_api::api_studio_start_job),
        )
        .route(
            "/api/books/{id}/audiobook/jobs/{job_id}/events",
            get(studio_api::api_studio_job_events),
        )
        .route(
            "/api/books/{id}/audiobook/jobs/{job_id}/chunks",
            get(studio_api::api_studio_job_chunks),
        )
        .route(
            "/api/books/{id}/audiobook/jobs/{job_id}/chunks/{chunk_id}/audio",
            get(studio_api::api_studio_chunk_audio),
        )
        .route(
            "/api/ai/config",
            get(ai_api::api_ai_get_config).put(ai_api::api_ai_put_config_route),
        )
        .route("/api/ai/models", get(ai_api::api_ai_list_models))
        .route(
            "/api/ai/models/{model_id}/download",
            post(ai_api::api_ai_download_model),
        )
        .route(
            "/api/ai/models/{org}/{repo}/download",
            post(ai_api::api_ai_download_model_namespaced),
        )
        .route("/api/ai/voices", get(ai_api::api_ai_list_voices))
        .route("/api/ai/voices/prompts", get(voices_api::api_voice_prompts))
        .route("/api/ai/voices/clone", post(voices_api::api_clone_voice))
        .route(
            "/api/ai/voices/{id}/samples",
            post(voices_api::api_add_voice_sample),
        )
        .route(
            "/api/ai/voices/{id}/preview",
            post(voices_api::api_preview_voice),
        )
        .route("/api/ai/voices/{id}", delete(voices_api::api_delete_voice))
        .route("/api/tts/speak", post(voices_api::api_tts_speak))
        .route(
            "/api/media-servers",
            get(media_servers_api::api_list_media_servers)
                .post(media_servers_api::api_create_media_server),
        )
        .route(
            "/api/media-servers/{id}",
            delete(media_servers_api::api_delete_media_server),
        )
        .route(
            "/api/media-servers/{id}/test",
            post(media_servers_api::api_test_media_server),
        )
        .route(
            "/api/media-servers/{id}/items",
            get(media_servers_api::api_list_media_server_items),
        )
        .route(
            "/api/media-servers/{id}/sync",
            post(media_servers_api::api_sync_media_server),
        )
        .route(
            "/api/media-servers/{id}/export-nfo",
            post(media_servers_api::api_export_media_server_nfo),
        )
        .route("/api/i18n/languages", get(i18n_api::api_i18n_languages))
        .route("/api/i18n/bundle/{lang}", get(i18n_api::api_i18n_bundle))
        .route(
            "/api/i18n/analyze-script",
            post(i18n_api::api_analyze_script),
        )
        .route(
            "/api/books/{id}/translate",
            post(i18n_api::api_translate_book_passage),
        )
        .route("/api/library/tag-browser", get(parity_api::api_tag_browser))
        .route(
            "/api/library/saved-searches",
            get(parity_api::api_list_saved_searches).post(parity_api::api_save_search),
        )
        .route(
            "/api/library/saved-searches/{name}",
            delete(parity_api::api_delete_saved_search),
        )
        .route("/api/library/tag-mapper", post(parity_api::api_tag_mapper))
        .route("/api/library/catalog", get(parity_api::api_export_catalog))
        .route("/api/library/check", post(parity_api::api_check_library))
        .route("/api/annotations", get(parity_api::api_global_annotations))
        .route("/api/books/{id}/similar", get(parity_api::api_similar_books))
        .route("/api/library/random", get(parity_api::api_random_book))
        .route(
            "/api/library/template-test",
            post(parity_api::api_template_test),
        )
        .route(
            "/api/preferences",
            get(prefs_api::api_get_preferences).put(prefs_api::api_put_preferences),
        )
        .route(
            "/api/preferences/reset",
            post(prefs_api::api_reset_preferences),
        )
        .route(
            "/api/custom-columns",
            get(prefs_api::api_list_custom_columns).post(prefs_api::api_create_custom_column),
        )
        .route(
            "/api/custom-columns/{label}",
            delete(prefs_api::api_delete_custom_column),
        )
        .route(
            "/api/plugboards/preview",
            post(prefs_api::api_plugboards_preview),
        )
        .route(
            "/api/templates/evaluate",
            post(prefs_api::api_templates_evaluate),
        )
        .route(
            "/api/books/{id}/editor/files",
            get(parity_api::api_editor_list_files),
        )
        .route(
            "/api/books/{id}/editor/file",
            get(parity_api::api_editor_read_file).put(parity_api::api_editor_write_file),
        )
        .route(
            "/api/books/{id}/editor/check",
            post(parity_api::api_editor_check_book),
        )
        .route(
            "/api/migrate/discover",
            get(backup_migrate_api::api_migrate_discover),
        )
        .route(
            "/api/migrate/plan",
            post(backup_migrate_api::api_migrate_plan),
        )
        .route(
            "/api/migrate/execute",
            post(backup_migrate_api::api_migrate_execute),
        )
        .route(
            "/api/library/backup/create",
            post(backup_migrate_api::api_backup_create),
        )
        .route(
            "/api/library/backup/download",
            get(backup_migrate_api::api_backup_download),
        )
        .route(
            "/api/library/backup/inspect",
            post(backup_migrate_api::api_backup_inspect),
        )
        .route(
            "/api/library/backup/verify",
            post(backup_migrate_api::api_backup_verify),
        )
        .route(
            "/api/library/backup/restore",
            post(backup_migrate_api::api_backup_restore),
        )
        .route(
            "/api/books/{id}/audiobook/jobs/{job_id}/chunks/{chunk_id}/select-take",
            post(studio_api::api_studio_select_take),
        )
        .route(
            "/api/books/{id}/audiobook/jobs/{job_id}/undo",
            post(studio_api::api_studio_undo),
        )
        .route(
            "/api/books/{id}/audiobook/jobs/{job_id}/redo",
            post(studio_api::api_studio_redo),
        )
        .route(
            "/api/books/{id}/audiobook/jobs/{job_id}/revisions",
            post(studio_api::api_studio_submit_revision),
        )
        .route(
            "/api/books/{id}/audiobook/cast",
            get(studio_api::api_studio_get_cast).put(studio_api::api_studio_put_cast),
        )
        .route(
            "/api/books/{id}/audiobook/pronunciations",
            get(studio_api::api_studio_get_pronunciations)
                .put(studio_api::api_studio_put_pronunciations),
        )
        .route(
            "/api/studio/voice/personas",
            get(studio_api::api_studio_voice_personas),
        )
        .route(
            "/api/studio/voice/validate-clip",
            post(studio_api::api_studio_validate_clip),
        )
        .route(
            "/api/studio/voice/judge",
            post(studio_api::api_studio_voice_judge),
        )
        .merge(mihon_api::mihon_router())
        .merge(trackers_api::trackers_router());

    let router = if let Some(dir) = web_dir {
        router.fallback(move |req: axum::extract::Request| {
            let dir = dir.clone();
            async move {
                let path = req.uri().path();
                if path == "/api"
                    || path.starts_with("/api/")
                    || path == "/opds"
                    || path.starts_with("/opds/")
                {
                    return ApiError::not_found(format!("route not found: {path}")).into_response();
                }
                let index = dir.join("index.html");
                let service = ServeDir::new(&dir).fallback(ServeFile::new(index));
                match service.oneshot(req).await {
                    Ok(resp) => resp.into_response(),
                    Err(infallible) => match infallible {},
                }
            }
        })
    } else {
        router
    };

    router
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ))
        .layer(axum::middleware::from_fn(security::csrf_origin_middleware))
        .layer(axum::middleware::from_fn(
            security::security_headers_middleware,
        ))
        .with_state(state)
}

/// Returns `true` if `origin` is a trusted local Tauri WebView or loopback origin.
pub fn is_allowed_desktop_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    if matches!(
        trimmed,
        "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
    ) {
        return true;
    }
    for prefix in ["http://127.0.0.1:", "http://localhost:"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit());
        }
    }
    matches!(trimmed, "http://127.0.0.1" | "http://localhost")
}

/// Axum middleware granting CORS headers exclusively to local Tauri and loopback origins.
pub async fn desktop_cors_middleware(req: Request, next: Next) -> Response {
    let allowed_origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .filter(|o| is_allowed_desktop_origin(o))
        .and_then(|o| HeaderValue::from_str(o).ok());

    let is_preflight = req.method() == Method::OPTIONS
        && req.headers().contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);

    let mut resp = if is_preflight {
        if allowed_origin.is_some() {
            StatusCode::NO_CONTENT.into_response()
        } else {
            StatusCode::FORBIDDEN.into_response()
        }
    } else {
        next.run(req).await
    };

    let headers = resp.headers_mut();
    headers.append(header::VARY, HeaderValue::from_static("Origin"));
    if let Some(origin) = allowed_origin {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS, HEAD"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("authorization, content-type, range, accept"),
        );
        headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("content-length, content-range, accept-ranges, content-disposition"),
        );
    }

    resp
}

/// Builds the Axum [`Router`] with desktop Tauri/loopback CORS headers enabled for
/// embedding `calibre-server` in-process on `127.0.0.1:0`.
pub fn build_desktop_router(state: AppState) -> Router {
    build_router(state).layer(axum::middleware::from_fn(desktop_cors_middleware))
}

/// Binds an ephemeral loopback listener strictly on `127.0.0.1:0` and spawns the desktop
/// `calibre-server` router with CORS enabled and graceful shutdown support.
pub async fn spawn_desktop_loopback_server(
    state: AppState,
) -> Result<(
    SocketAddr,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
)> {
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
    let addr = listener.local_addr()?;
    let router = build_desktop_router(state);
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
    });
    Ok((addr, shutdown_tx, handle))
}

/// Opens the library at `config.library_path`, initializes `state_dir/auth.db`, and serves HTTP until shutdown.
pub async fn serve(config: ServerConfig) -> Result<()> {
    let library = Library::open(&config.library_path).await?;
    let state_dir = config
        .state_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from(".calibre-server-state"));
    let auth_db = Arc::new(AuthDb::open(&state_dir.join("auth.db")).await?);
    let state = AppState::new(library, config.catalog_title)
        .with_state_dir(Some(state_dir))
        .with_auth_db(auth_db)
        .with_auth_required(config.auth_required)
        .with_web_dir(config.web_dir)
        .with_cookie_secure(config.cookie_secure);
    let addr = SocketAddr::new(config.host, config.port);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, build_router(state)).await?;
    Ok(())
}

#[derive(Debug, Default, Deserialize)]
struct SearchQuery {
    q: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ReadAlongQuery {
    edition: Option<String>,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
}

#[derive(Debug, Serialize)]
struct BooksListResponse {
    books: Vec<BookRecord>,
    total: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChapterSummary {
    pub index: usize,
    pub title: String,
    pub block_count: usize,
    pub char_count: usize,
}

#[derive(Debug, Serialize)]
struct ChaptersResponse {
    book_id: i64,
    format: String,
    chapters: Vec<ChapterSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterBlockResponse {
    pub index: usize,
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    pub href: Option<String>,
    pub mathml: Option<String>,
    pub tex: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CachedChapterEntry {
    pub title: String,
    pub text: String,
    pub char_count: usize,
    pub word_count: usize,
    pub blocks: Vec<ChapterBlockResponse>,
}

#[derive(Debug, Clone)]
pub struct CachedParsedBook {
    pub summaries: Vec<ChapterSummary>,
    pub chapters: Vec<CachedChapterEntry>,
}

type ParsedBookCacheKey = (PathBuf, u64, u128);

/// Maximum number of parsed books kept in the in-memory LRU cache.
pub const PARSED_BOOK_CACHE_CAPACITY: usize = 8;

/// Bounded LRU cache of parsed book documents with per-path singleflight coalescing.
pub struct ParsedBookCache {
    capacity: usize,
    entries: Mutex<Vec<(ParsedBookCacheKey, Arc<CachedParsedBook>)>>,
    inflight: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
    parse_count: AtomicU64,
}

impl Default for ParsedBookCache {
    fn default() -> Self {
        Self::new(PARSED_BOOK_CACHE_CAPACITY)
    }
}

impl ParsedBookCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: Mutex::new(Vec::new()),
            inflight: Mutex::new(HashMap::new()),
            parse_count: AtomicU64::new(0),
        }
    }

    /// Number of times a book has been parsed from disk (cache misses).
    pub fn parse_count(&self) -> u64 {
        self.parse_count.load(Ordering::Relaxed)
    }

    fn get_cached(&self, key: &ParsedBookCacheKey) -> Option<Arc<CachedParsedBook>> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let idx = entries.iter().position(|(k, _)| k == key)?;
        let entry = entries.remove(idx);
        let value = Arc::clone(&entry.1);
        entries.push(entry);
        Some(value)
    }

    fn insert_cached(&self, key: ParsedBookCacheKey, value: Arc<CachedParsedBook>) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        // Drop any exact match or stale version for the same path.
        entries.retain(|(k, _)| k.0 != key.0);
        while entries.len() >= self.capacity {
            entries.remove(0);
        }
        entries.push((key, value));
    }

    fn acquire_path_lock(&self, path: &Path) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(path.to_path_buf())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    fn release_path_lock_if_idle(&self, path: &Path, lock: Arc<tokio::sync::Mutex<()>>) {
        let mut map = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get(path)
            && Arc::ptr_eq(existing, &lock)
            && Arc::strong_count(existing) == 2
        {
            map.remove(path);
        }
    }

    /// Returns the cached parsed book for `path`, or parses it once under a per-path singleflight lock.
    pub async fn get_or_parse(&self, path: &Path) -> Result<Arc<CachedParsedBook>, ApiError> {
        let meta = tokio::fs::metadata(path)
            .await
            .map_err(|e| ApiError::internal(format!("failed to read file metadata: {e}")))?;
        let key = (path.to_path_buf(), meta.len(), file_mtime_nanos(&meta));

        if let Some(cached) = self.get_cached(&key) {
            return Ok(cached);
        }

        let path_lock = self.acquire_path_lock(path);
        let guard = path_lock.lock().await;

        if let Some(cached) = self.get_cached(&key) {
            drop(guard);
            self.release_path_lock_if_idle(path, path_lock);
            return Ok(cached);
        }

        let parse_path = path.to_path_buf();
        self.parse_count.fetch_add(1, Ordering::Relaxed);
        let parse_result = tokio::task::spawn_blocking(move || {
            let doc = parse_file(&parse_path, None)
                .map_err(|e| format!("failed to parse format: {e}"))?;
            let mut summaries = Vec::with_capacity(doc.chapters.len());
            let mut chapters = Vec::with_capacity(doc.chapters.len());
            for (index, ch) in doc.chapters.into_iter().enumerate() {
                let char_count = ch.text.chars().count();
                let word_count = ch.text.split_whitespace().count();
                let blocks: Vec<ChapterBlockResponse> =
                    calibre_formats::coalesce_reader_blocks(&ch.blocks)
                        .into_iter()
                        .map(|block| ChapterBlockResponse {
                            index: block.index,
                            kind: block.kind.as_str().to_string(),
                            text: block.text,
                            html: block.html,
                            href: block.href,
                            mathml: block.mathml,
                            tex: block.tex,
                        })
                        .collect();
                summaries.push(ChapterSummary {
                    index,
                    title: ch.title.clone(),
                    block_count: blocks.len(),
                    char_count,
                });
                chapters.push(CachedChapterEntry {
                    title: ch.title,
                    text: ch.text,
                    char_count,
                    word_count,
                    blocks,
                });
            }
            Ok::<_, String>(CachedParsedBook {
                summaries,
                chapters,
            })
        })
        .await;

        let parsed = match parse_result {
            Ok(Ok(book)) => {
                let arc = Arc::new(book);
                self.insert_cached(key, Arc::clone(&arc));
                Ok(arc)
            }
            Ok(Err(msg)) => Err(ApiError::internal(msg)),
            Err(e) => Err(ApiError::internal(e.to_string())),
        };

        drop(guard);
        self.release_path_lock_if_idle(path, path_lock);
        parsed
    }
}

pub(crate) fn file_mtime_nanos(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Zero-copy wrapper allowing `Arc<Vec<u8>>` to back an `axum::body::Bytes` response body.
struct SharedVec(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedVec {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

pub(crate) fn shared_bytes_body(bytes: &Arc<Vec<u8>>) -> Body {
    Body::from(axum::body::Bytes::from_owner(SharedVec(Arc::clone(bytes))))
}

/// Maximum number of extracted EPUB assets kept in the in-memory LRU cache.
pub const EPUB_ASSET_CACHE_MAX_ENTRIES: usize = 64;
/// Maximum total payload bytes kept in the EPUB asset LRU cache (32 MiB).
pub const EPUB_ASSET_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;

pub type EpubAssetCacheKey = (PathBuf, u64, u128, String);

/// Cached EPUB asset entry containing raw bytes, static MIME type, and strong ETag.
#[derive(Debug, Clone)]
pub struct CachedEpubAsset {
    pub bytes: Arc<Vec<u8>>,
    pub mime: &'static str,
    pub etag: String,
}

#[derive(Default)]
struct EpubAssetCacheInner {
    entries: Vec<(EpubAssetCacheKey, CachedEpubAsset)>,
    total_bytes: usize,
}

/// Bounded LRU cache (by entry count and total byte size) of extracted EPUB assets.
pub struct EpubAssetCache {
    max_entries: usize,
    max_bytes: usize,
    inner: Mutex<EpubAssetCacheInner>,
}

impl Default for EpubAssetCache {
    fn default() -> Self {
        Self::new(EPUB_ASSET_CACHE_MAX_ENTRIES, EPUB_ASSET_CACHE_MAX_BYTES)
    }
}

impl EpubAssetCache {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            max_bytes,
            inner: Mutex::new(EpubAssetCacheInner::default()),
        }
    }

    pub fn get(&self, key: &EpubAssetCacheKey) -> Option<CachedEpubAsset> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let idx = inner.entries.iter().position(|(k, _)| k == key)?;
        let entry = inner.entries.remove(idx);
        let value = entry.1.clone();
        inner.entries.push(entry);
        Some(value)
    }

    pub fn insert(&self, key: EpubAssetCacheKey, value: CachedEpubAsset) {
        let entry_bytes = value.bytes.len();
        if entry_bytes > self.max_bytes {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut removed_bytes = 0usize;
        inner.entries.retain(|(k, v)| {
            let drop_entry = k == &key || (k.0 == key.0 && (k.1 != key.1 || k.2 != key.2));
            if drop_entry {
                removed_bytes += v.bytes.len();
            }
            !drop_entry
        });
        inner.total_bytes = inner.total_bytes.saturating_sub(removed_bytes);

        while !inner.entries.is_empty()
            && (inner.entries.len() >= self.max_entries
                || inner.total_bytes.saturating_add(entry_bytes) > self.max_bytes)
        {
            let (_, evicted) = inner.entries.remove(0);
            inner.total_bytes = inner.total_bytes.saturating_sub(evicted.bytes.len());
        }
        inner.total_bytes += entry_bytes;
        inner.entries.push((key, value));
    }

    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn total_bytes(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .total_bytes
    }
}

fn compute_epub_asset_etag(
    book_id: i64,
    file_len: u64,
    mtime_nanos: u128,
    normalized_asset: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"calibre-epub-asset-v1:");
    hasher.update(book_id.to_le_bytes());
    hasher.update(file_len.to_le_bytes());
    hasher.update(mtime_nanos.to_le_bytes());
    hasher.update(normalized_asset.as_bytes());
    let digest = hasher.finalize();
    format!("\"{}\"", hex::encode(&digest[..16]))
}

#[derive(Debug, Serialize, Deserialize)]
struct ChapterContentResponse {
    book_id: i64,
    index: usize,
    title: String,
    total_chapters: usize,
    word_count: usize,
    char_count: usize,
    blocks: Vec<ChapterBlockResponse>,
}

#[derive(Debug, Serialize)]
struct HealthResponse {
    status: &'static str,
}

async fn api_health() -> Json<HealthResponse> {
    Json(HealthResponse { status: "ok" })
}

/// Structured JSON API error returned by server handlers.
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn bad_request(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: msg.into(),
        }
    }

    fn unauthorized(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            message: msg.into(),
        }
    }

    fn forbidden(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            message: msg.into(),
        }
    }

    fn conflict(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: msg.into(),
        }
    }

    fn not_found(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: msg.into(),
        }
    }

    fn internal(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: msg.into(),
        }
    }
}

impl From<DbError> for ApiError {
    fn from(err: DbError) -> Self {
        match err {
            DbError::BookNotFound(id) => Self::not_found(format!("book {id} not found")),
            DbError::FormatNotFound { book_id, format } => {
                Self::not_found(format!("book {book_id} has no format {format}"))
            }
            DbError::InvalidQuery(msg) | DbError::InvalidInput(msg) => Self::bad_request(msg),
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<PathValidationError> for ApiError {
    fn from(err: PathValidationError) -> Self {
        match err {
            PathValidationError::BadRequest(msg) => Self::bad_request(msg),
            PathValidationError::NotFound(msg) => Self::not_found(msg),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorBody {
                error: self.message,
            }),
        )
            .into_response()
    }
}

pub(crate) fn require_admin_user_if_auth_enabled(
    state: &AppState,
    user: Option<&auth::AuthenticatedUser>,
) -> Result<(), ApiError> {
    if !state.auth_required {
        return Ok(());
    }
    let Some(principal) = user else {
        return Err(ApiError::unauthorized("authentication required"));
    };
    if principal.user.role != "admin" {
        return Err(ApiError::forbidden("admin role required"));
    }
    Ok(())
}

pub(crate) fn require_admin_if_auth_enabled(
    state: &AppState,
    user: Option<&axum::Extension<auth::AuthenticatedUser>>,
) -> Result<(), ApiError> {
    require_admin_user_if_auth_enabled(state, user.map(|ext| &ext.0))
}

pub(crate) fn validate_safe_fs_path(path: &Path, label: &str) -> Result<(), ApiError> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.is_empty() {
        return Err(ApiError::bad_request(format!("{label} must not be empty")));
    }
    if bytes.contains(&0) {
        return Err(ApiError::bad_request(format!(
            "{label} must not contain NUL bytes"
        )));
    }
    #[cfg(not(windows))]
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(ApiError::bad_request(format!(
            "{label} must not contain a Windows drive prefix"
        )));
    }
    #[cfg(windows)]
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && !(bytes.len() >= 3 && (bytes[2] == b'\\' || bytes[2] == b'/'))
    {
        return Err(ApiError::bad_request(format!(
            "{label} must not be a drive-relative Windows path"
        )));
    }
    if bytes
        .split(|&b| b == b'/' || b == b'\\')
        .any(|seg| seg == b"." || seg == b"..")
    {
        return Err(ApiError::bad_request(format!(
            "{label} must not contain dot or parent traversal segments (. or ..)"
        )));
    }
    if bytes
        .iter()
        .all(|&b| b == b'.' || b == b'/' || b == b'\\')
    {
        return Err(ApiError::bad_request(format!(
            "{label} must not be empty or dot-only"
        )));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::ParentDir | Component::CurDir => {
                return Err(ApiError::bad_request(format!(
                    "{label} must not contain dot or parent traversal segments"
                )));
            }
            #[cfg(not(windows))]
            Component::Prefix(_) => {
                return Err(ApiError::bad_request(format!(
                    "{label} must not contain prefix segments"
                )));
            }
            #[cfg(windows)]
            Component::Prefix(prefix) => {
                if !matches!(prefix.kind(), std::path::Prefix::Disk(_)) {
                    return Err(ApiError::bad_request(format!(
                        "{label} must not contain non-disk path prefixes"
                    )));
                }
            }
            Component::Normal(_) => has_normal = true,
            Component::RootDir => {}
        }
    }
    if !has_normal {
        return Err(ApiError::bad_request(format!(
            "{label} must contain a valid path name"
        )));
    }
    Ok(())
}

pub(crate) fn validate_http_url_no_metadata(raw: &str, label: &str) -> Result<(), ApiError> {
    security::validate_http_url_no_metadata(raw, label)
}

fn is_active_content_mime(content_type: &str) -> bool {
    let base = content_type
        .split(';')
        .next()
        .unwrap_or(content_type)
        .trim()
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "text/html" | "application/xhtml+xml" | "image/svg+xml"
    )
}

fn xml_response(body: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, HeaderValue::from_static(ATOM_CONTENT_TYPE))],
        body,
    )
        .into_response()
}

fn opds2_response<T: Serialize>(value: &T) -> Result<Response, ApiError> {
    let json = serde_json::to_vec(value).map_err(|e| ApiError::internal(e.to_string()))?;
    Ok((
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static(OPDS2_CONTENT_TYPE),
        )],
        json,
    )
        .into_response())
}

async fn load_books_filtered(
    library: &Library,
    query: Option<&str>,
) -> Result<Vec<BookRecord>, ApiError> {
    match query.map(str::trim).filter(|q| !q.is_empty()) {
        Some(q) => Ok(library.search(q).await?),
        None => Ok(library.list_books().await?),
    }
}

async fn opds1_root(State(state): State<AppState>) -> Result<Response, ApiError> {
    let library = state.current_library().await;
    let books = library.list_books().await?;
    Ok(xml_response(render_opds1_root(
        &state.catalog_title,
        books.len(),
    )))
}

async fn opds1_all(State(state): State<AppState>) -> Result<Response, ApiError> {
    let library = state.current_library().await;
    let books = library.list_books().await?;
    Ok(xml_response(render_opds1_acquisition(
        "urn:calibre-rs:opds:all",
        &format!("{} — All Books", state.catalog_title),
        "/opds/all",
        &books,
    )))
}

async fn opds1_search(
    State(state): State<AppState>,
    Query(params): Query<SearchQuery>,
) -> Result<Response, ApiError> {
    let library = state.current_library().await;
    let q = params.q.as_deref().unwrap_or("").trim();
    let books = load_books_filtered(&library, Some(q)).await?;
    let title = if q.is_empty() {
        format!("{} — Search", state.catalog_title)
    } else {
        format!("{} — Search: {q}", state.catalog_title)
    };
    Ok(xml_response(render_opds1_acquisition(
        "urn:calibre-rs:opds:search",
        &title,
        &opds1_search_href(q),
        &books,
    )))
}

async fn opds2_root(State(state): State<AppState>) -> Result<Response, ApiError> {
    let library = state.current_library().await;
    let books = library.list_books().await?;
    let feed = build_opds2_root(&state.catalog_title, books.len());
    opds2_response(&feed)
}

async fn opds2_books(
    State(state): State<AppState>,
    Query(params): Query<SearchQuery>,
) -> Result<Response, ApiError> {
    let library = state.current_library().await;
    let q = params.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let books = load_books_filtered(&library, q).await?;
    let title = match q {
        Some(q) => format!("{} — Search: {q}", state.catalog_title),
        None => format!("{} — All Books", state.catalog_title),
    };
    let feed = build_opds2_books(&title, &opds2_books_href(q), &books);
    opds2_response(&feed)
}

async fn api_list_books(
    State(state): State<AppState>,
    Query(params): Query<SearchQuery>,
) -> Result<Json<BooksListResponse>, ApiError> {
    let library = state.current_library().await;
    let books = load_books_filtered(&library, params.q.as_deref()).await?;
    let total = books.len();
    Ok(Json(BooksListResponse { books, total }))
}

async fn api_get_book(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
) -> Result<Json<BookRecord>, ApiError> {
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    Ok(Json(book))
}

pub const READABLE_FORMAT_PRIORITY: &[&str] = &[
    "EPUB", "AZW3", "MOBI", "PDF", "DOCX", "HTML", "HTM", "XHTML", "TXT", "MD", "FB2", "CBZ",
    "CBT", "CBR", "CB7",
];

fn find_readable_format_path(
    library_root: &Path,
    book: &BookRecord,
) -> Result<Option<(String, PathBuf)>, ApiError> {
    for preferred in READABLE_FORMAT_PRIORITY {
        if let Some(fmt) = book
            .formats
            .iter()
            .find(|f| f.format.eq_ignore_ascii_case(preferred))
        {
            let safe_path = resolve_safe_asset_path(library_root, &book.path, &fmt.path)?;
            return Ok(Some((fmt.format.to_ascii_lowercase(), safe_path)));
        }
    }
    Ok(None)
}

async fn api_book_chapters(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
) -> Result<Json<ChaptersResponse>, ApiError> {
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;

    if let Some((fmt_name, safe_path)) = find_readable_format_path(library.root(), &book)? {
        let parsed = state.parsed_books.get_or_parse(&safe_path).await?;
        return Ok(Json(ChaptersResponse {
            book_id,
            format: fmt_name,
            chapters: parsed.summaries.clone(),
        }));
    }

    // Fallback: extract distinct chapters from a sidecar read-along JSON if present.
    if let Some(readalong_path) = find_readalong_file(library.root(), &book, None).await? {
        let raw = tokio::fs::read_to_string(&readalong_path)
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let bundle: calibre_formats::ReadAlongBundle = serde_json::from_str(&raw)
            .map_err(|e| ApiError::internal(format!("invalid read-along json: {e}")))?;
        let mut chapters: Vec<ChapterSummary> = Vec::new();
        for interval in bundle.intervals {
            let title = interval.passage.chapter;
            if let Some(last) = chapters.last_mut()
                && last.title == title
            {
                last.block_count += 1;
                last.char_count += interval.passage.text.chars().count();
                continue;
            }
            let index = chapters.len();
            chapters.push(ChapterSummary {
                index,
                title,
                block_count: 1,
                char_count: interval.passage.text.chars().count(),
            });
        }
        return Ok(Json(ChaptersResponse {
            book_id,
            format: "readalong".into(),
            chapters,
        }));
    }

    Err(ApiError::not_found(format!(
        "no readable chapter source for book {book_id}"
    )))
}

async fn api_book_chapter_content(
    State(state): State<AppState>,
    AxumPath((book_id, chapter_index)): AxumPath<(i64, usize)>,
) -> Result<Json<ChapterContentResponse>, ApiError> {
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;

    let Some((_fmt_name, safe_path)) = find_readable_format_path(library.root(), &book)? else {
        return Err(ApiError::not_found(format!(
            "no readable chapter source for book {book_id}"
        )));
    };

    let parsed = state.parsed_books.get_or_parse(&safe_path).await?;

    let total_chapters = parsed.chapters.len();
    let Some(chapter) = parsed.chapters.get(chapter_index) else {
        return Err(ApiError::not_found(format!(
            "chapter {chapter_index} not found for book {book_id} (total {total_chapters})"
        )));
    };

    Ok(Json(ChapterContentResponse {
        book_id,
        index: chapter_index,
        title: chapter.title.clone(),
        total_chapters,
        word_count: chapter.word_count,
        char_count: chapter.char_count,
        blocks: chapter.blocks.clone(),
    }))
}

fn validate_epub_asset_path(raw: &str) -> Result<String, ApiError> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(ApiError::bad_request("invalid asset path"));
    }
    if raw.starts_with('/') || raw.starts_with('\\') || raw.contains('\\') {
        return Err(ApiError::bad_request("asset path must be relative"));
    }
    let decoded = percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .map_err(|_| ApiError::bad_request("invalid UTF-8 in asset path"))?;
    if decoded.is_empty()
        || decoded.contains('\0')
        || decoded.starts_with('/')
        || decoded.starts_with('\\')
        || decoded.contains('\\')
    {
        return Err(ApiError::bad_request("unsafe asset path"));
    }
    let mut parts = Vec::new();
    for segment in decoded.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err(ApiError::bad_request(
                "asset path cannot contain parent traversal segments",
            ));
        }
        parts.push(segment);
    }
    if parts.is_empty() {
        return Err(ApiError::bad_request("empty asset path"));
    }
    Ok(parts.join("/"))
}

fn mime_for_epub_asset(entry_name: &str, reported: &str) -> &'static str {
    let ext = Path::new(entry_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    if let Some(ext) = ext {
        let mapped = match ext.as_str() {
            "svg" | "svgz" => Some("image/svg+xml"),
            "gif" => Some("image/gif"),
            "avif" => Some("image/avif"),
            "ico" => Some("image/x-icon"),
            "bmp" => Some("image/bmp"),
            "css" => Some("text/css; charset=utf-8"),
            "woff2" => Some("font/woff2"),
            "woff" => Some("font/woff"),
            "ttf" => Some("font/ttf"),
            "otf" => Some("font/otf"),
            _ => {
                let m = mime_for_format(&ext);
                (m != "application/octet-stream").then_some(m)
            }
        };
        if let Some(mime) = mapped {
            return mime;
        }
    }
    match reported.to_ascii_lowercase().as_str() {
        "image/jpeg" => "image/jpeg",
        "image/png" => "image/png",
        "image/webp" => "image/webp",
        "image/gif" => "image/gif",
        "image/svg+xml" => "image/svg+xml",
        "text/css" => "text/css; charset=utf-8",
        "application/xhtml+xml" => "application/xhtml+xml; charset=utf-8",
        "application/xml" => "application/xml; charset=utf-8",
        "font/woff2" => "font/woff2",
        "font/woff" => "font/woff",
        "font/ttf" => "font/ttf",
        "font/otf" => "font/otf",
        _ => "application/octet-stream",
    }
}

const ASSET_CACHE_CONTROL: &str = "private, max-age=3600";
const ASSET_CSP_SANDBOX: &str = "sandbox; default-src 'none'";
const ASSET_NOSNIFF: &str = "nosniff";

fn attach_asset_headers(resp: &mut Response, etag: &str) {
    let headers = resp.headers_mut();
    if let Ok(etag_val) = HeaderValue::from_str(etag) {
        headers.insert(header::ETAG, etag_val);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static(ASSET_NOSNIFF),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(ASSET_CSP_SANDBOX),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(ASSET_CACHE_CONTROL),
    );
}

async fn api_book_asset(
    State(state): State<AppState>,
    AxumPath((book_id, asset_raw)): AxumPath<(i64, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let normalized = validate_epub_asset_path(&asset_raw)?;
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;

    let epub_fmt = book
        .formats
        .iter()
        .find(|f| f.format.eq_ignore_ascii_case("EPUB"))
        .ok_or_else(|| ApiError::not_found(format!("book {book_id} has no EPUB format")))?;
    let safe_epub = resolve_safe_asset_path(library.root(), &book.path, &epub_fmt.path)?;

    let meta = tokio::fs::metadata(&safe_epub)
        .await
        .map_err(|e| ApiError::internal(format!("failed to read EPUB metadata: {e}")))?;
    let file_len = meta.len();
    let mtime_nanos = file_mtime_nanos(&meta);
    let cache_key = (safe_epub.clone(), file_len, mtime_nanos, normalized.clone());

    let cached = if let Some(hit) = state.epub_assets.get(&cache_key) {
        hit
    } else {
        let extract_norm = normalized.clone();
        let (bytes, mime) =
            tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, &'static str), ApiError> {
                let epub_bytes =
                    fs::read(&safe_epub).map_err(|e| ApiError::internal(e.to_string()))?;
                let entries = inspect_epub_entries(&epub_bytes).map_err(|e| {
                    ApiError::internal(format!("failed to read EPUB archive: {e}"))
                })?;

                let suffix = format!("/{extract_norm}");
                let matched = entries
                    .iter()
                    .find(|e| {
                        let clean = e.name.trim_start_matches("./");
                        clean == extract_norm
                    })
                    .or_else(|| {
                        entries.iter().find(|e| {
                            let clean = e.name.trim_start_matches("./");
                            clean.ends_with(&suffix)
                        })
                    })
                    .ok_or_else(|| {
                        ApiError::not_found(format!(
                            "asset '{extract_norm}' not found in book {book_id}"
                        ))
                    })?;

                let entry_name = matched.name.clone();
                let mime = mime_for_epub_asset(&entry_name, &matched.media_type);
                let data = read_epub_entry(&epub_bytes, &entry_name).map_err(|e| {
                    ApiError::internal(format!("failed to extract EPUB asset: {e}"))
                })?;
                Ok((data, mime))
            })
            .await
            .map_err(|e| ApiError::internal(e.to_string()))??;

        let etag = compute_epub_asset_etag(book_id, file_len, mtime_nanos, &normalized);
        let entry = CachedEpubAsset {
            bytes: Arc::new(bytes),
            mime,
            etag,
        };
        state.epub_assets.insert(cache_key, entry.clone());
        entry
    };

    if comics_api::etag_matches(&headers, &cached.etag) {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        attach_asset_headers(&mut resp, &cached.etag);
        return Ok(resp);
    }

    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, HeaderValue::from_static(cached.mime))
        .body(shared_bytes_body(&cached.bytes))
        .map_err(|e| ApiError::internal(e.to_string()))?;
    attach_asset_headers(&mut resp, &cached.etag);
    Ok(resp)
}

pub(crate) async fn find_readalong_file(
    library_root: &Path,
    book: &BookRecord,
    edition: Option<&str>,
) -> Result<Option<PathBuf>, ApiError> {
    let safe_rel = validate_relative_book_dir(&book.path)?;
    let book_dir = library_root.join(&safe_rel);
    if !tokio::fs::metadata(&book_dir)
        .await
        .is_ok_and(|m| m.is_dir())
    {
        return Ok(None);
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut entries = tokio::fs::read_dir(&book_dir)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let is_readalong = lower == "readalong.json" || lower.ends_with(".readalong.json");
        if !is_readalong {
            continue;
        }
        if let Some(ed) = edition
            && !ed.is_empty()
        {
            let ed_lower = ed.to_ascii_lowercase();
            if lower != "readalong.json" && !lower.contains(&ed_lower) {
                continue;
            }
        }
        candidates.push(path);
    }
    candidates.sort();

    for cand in candidates {
        let safe = resolve_safe_asset_path(library_root, &book.path, &cand)?;
        if let Some(ed) = edition.map(str::trim).filter(|s| !s.is_empty())
            && let Ok(bytes) = tokio::fs::read(&safe).await
            && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes)
            && let Some(bundle_ed) = val.get("edition").and_then(|v| v.as_str())
            && !bundle_ed.eq_ignore_ascii_case(ed)
        {
            continue;
        }
        return Ok(Some(safe));
    }

    Ok(None)
}

async fn api_book_readalong(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    Query(params): Query<ReadAlongQuery>,
) -> Result<Response, ApiError> {
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let Some(path) =
        find_readalong_file(library.root(), &book, params.edition.as_deref()).await?
    else {
        return Err(ApiError::not_found(format!(
            "no read-along bundle found for book {book_id}"
        )));
    };
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok((
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        )],
        bytes,
    )
        .into_response())
}

async fn api_book_cover(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let safe_rel = validate_relative_book_dir(&book.path)?;
    let cover_path = library.root().join(safe_rel).join("cover.jpg");
    let safe_path = resolve_safe_asset_path(library.root(), &book.path, &cover_path)?;
    stream_file_with_range(safe_path, "image/jpeg", "cover.jpg", &method, &headers).await
}

async fn api_book_format(
    State(state): State<AppState>,
    AxumPath((book_id, fmt_raw)): AxumPath<(i64, String)>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    // Reject path traversal / invalid tokens immediately before hitting the DB.
    let fmt_upper = validate_format_token(&fmt_raw)?;
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;

    let fmt_info = book
        .formats
        .iter()
        .find(|f| f.format.eq_ignore_ascii_case(&fmt_upper))
        .ok_or_else(|| ApiError::not_found(format!("book {book_id} has no format {fmt_upper}")))?;

    let safe_path = resolve_safe_asset_path(library.root(), &book.path, &fmt_info.path)?;
    let mime = mime_for_format(&fmt_info.format);
    let download_name = safe_download_filename(&fmt_info.name, &fmt_info.format);

    stream_file_with_range(safe_path, mime, &download_name, &method, &headers).await
}

async fn stream_file_with_range(
    path: PathBuf,
    content_type: &'static str,
    download_name: &str,
    method: &Method,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let mut file = tokio::fs::File::open(&path)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let meta = file
        .metadata()
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let total_len = meta.len();

    let force_attachment = is_active_content_mime(content_type);
    let disp_kind = if force_attachment {
        "attachment"
    } else {
        "inline"
    };
    let disposition = format!("{disp_kind}; filename=\"{download_name}\"");
    let content_type_val = HeaderValue::from_static(content_type);
    let accept_ranges_val = HeaderValue::from_static("bytes");
    let disposition_val = HeaderValue::from_str(&disposition)
        .unwrap_or_else(|_| HeaderValue::from_static(disp_kind));

    if let Some(range_header) = headers.get(header::RANGE) {
        let range_str = range_header.to_str().unwrap_or("");
        match parse_byte_range(range_str, total_len) {
            Ok(range) => {
                let slice_len = range.len();
                let content_range = range.content_range_header(total_len);
                let builder = Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_TYPE, content_type_val)
                    .header(
                        header::X_CONTENT_TYPE_OPTIONS,
                        HeaderValue::from_static("nosniff"),
                    )
                    .header(header::ACCEPT_RANGES, accept_ranges_val)
                    .header(header::CONTENT_RANGE, content_range)
                    .header(header::CONTENT_LENGTH, slice_len.to_string())
                    .header(header::CONTENT_DISPOSITION, disposition_val);

                if method == Method::HEAD {
                    return builder
                        .body(Body::empty())
                        .map_err(|e| ApiError::internal(e.to_string()));
                }

                file.seek(SeekFrom::Start(range.start))
                    .await
                    .map_err(|e| ApiError::internal(e.to_string()))?;
                let stream = ReaderStream::new(file.take(slice_len));
                return builder
                    .body(Body::from_stream(stream))
                    .map_err(|e| ApiError::internal(e.to_string()));
            }
            Err(_) => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::ACCEPT_RANGES, accept_ranges_val)
                    .header(header::CONTENT_RANGE, format!("bytes */{total_len}"))
                    .header(header::CONTENT_LENGTH, "0")
                    .body(Body::empty())
                    .map_err(|e| ApiError::internal(e.to_string()));
            }
        }
    }

    let builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type_val)
        .header(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        )
        .header(header::ACCEPT_RANGES, accept_ranges_val)
        .header(header::CONTENT_LENGTH, total_len.to_string())
        .header(header::CONTENT_DISPOSITION, disposition_val);

    if method == Method::HEAD {
        return builder
            .body(Body::empty())
            .map_err(|e| ApiError::internal(e.to_string()));
    }

    let stream = ReaderStream::new(file);
    builder
        .body(Body::from_stream(stream))
        .map_err(|e| ApiError::internal(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use calibre_db::NewBook;
    use calibre_formats::{Block, BlockKind, Chapter, Document, write_epub_bytes, write_epub_entry};
    use tempfile::TempDir;

    fn sample_epub_with_image() -> Vec<u8> {
        let ch1 = Chapter::from_blocks(
            "Down the Rabbit-Hole",
            vec![
                Block::new(
                    "b0",
                    BlockKind::Heading,
                    "c1#0",
                    "Down the Rabbit-Hole",
                ),
                Block::new(
                    "b1",
                    BlockKind::Paragraph,
                    "c1#1",
                    "Alice was beginning to get very tired of sitting by her sister on the bank.",
                ),
            ],
        );
        let ch2 = Chapter::from_blocks(
            "The Pool of Tears",
            vec![Block::new(
                "b2",
                BlockKind::Paragraph,
                "c2#0",
                "Curiouser and curiouser!",
            )],
        );
        let mut doc = Document::new("Alice's Adventures in Wonderland", "EPUB", vec![ch1, ch2]);
        doc.authors = vec!["Lewis Carroll".to_string()];
        let epub = write_epub_bytes(&doc).expect("write epub");
        // Tiny 1x1 PNG bytes embedded inside OEBPS/images/rabbit.png.
        let png: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52,
        ];
        write_epub_entry(&epub, "OEBPS/images/rabbit.png", png).expect("embed png")
    }

    #[tokio::test]
    async fn chapter_content_and_safe_asset_streaming_endpoints() {
        let tmp = TempDir::new().expect("tempdir");
        let lib = Library::create(tmp.path().join("lib"))
            .await
            .expect("create library");
        let epub_path = tmp.path().join("alice.epub");
        let epub_bytes = sample_epub_with_image();
        fs::write(&epub_path, &epub_bytes).expect("write alice.epub");

        let mut new_book = NewBook::new("Alice's Adventures in Wonderland");
        new_book.authors = vec!["Lewis Carroll".to_string()];
        new_book.format_files = vec![epub_path];
        let book = lib.add_book(new_book).await.expect("add book");

        let router = build_router(AppState::new(lib, "Test"));

        // Chapter 0 returns structured blocks and accurate counts.
        let req = Request::builder()
            .uri(format!("/api/books/{}/chapters/0", book.id))
            .body(Body::empty())
            .expect("build req");
        let resp = router.clone().oneshot(req).await.expect("chapters/0");
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
        let parsed: ChapterContentResponse = serde_json::from_slice(&body).expect("json");
        assert_eq!(parsed.book_id, book.id);
        assert_eq!(parsed.index, 0);
        assert_eq!(parsed.total_chapters, 2);
        assert!(parsed.word_count > 5);
        assert!(parsed.char_count > 20);
        assert!(!parsed.blocks.is_empty());
        assert_eq!(parsed.blocks[0].index, 0);

        // Out-of-range chapter and unknown book return 404.
        let req_oob = Request::builder()
            .uri(format!("/api/books/{}/chapters/99", book.id))
            .body(Body::empty())
            .expect("build oob req");
        assert_eq!(
            router.clone().oneshot(req_oob).await.expect("oob").status(),
            StatusCode::NOT_FOUND
        );
        let req_missing = Request::builder()
            .uri("/api/books/9999/chapters/0")
            .body(Body::empty())
            .expect("build missing req");
        assert_eq!(
            router
                .clone()
                .oneshot(req_missing)
                .await
                .expect("missing")
                .status(),
            StatusCode::NOT_FOUND
        );

        // Valid asset streaming by full entry path and by suffix match.
        for asset_path in ["OEBPS/images/rabbit.png", "images/rabbit.png"] {
            let req_asset = Request::builder()
                .uri(format!("/api/books/{}/assets/{asset_path}", book.id))
                .body(Body::empty())
                .expect("build asset req");
            let resp_asset = router.clone().oneshot(req_asset).await.expect("asset resp");
            assert_eq!(resp_asset.status(), StatusCode::OK);
            assert_eq!(
                resp_asset
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok()),
                Some("image/png")
            );
            let data = to_bytes(resp_asset.into_body(), 4096)
                .await
                .expect("asset body");
            assert_eq!(&data[..4], b"\x89PNG");
        }

        // Unsafe traversal / null / leading-slash paths are rejected with 400.
        for bad in [
            "..%2Fsecret.txt",
            "OEBPS/..%2F..%2Fetc/passwd",
            "%2Fetc/passwd",
            "images/bad%00.png",
            "images%5Crabbit.png",
        ] {
            let req_bad = Request::builder()
                .uri(format!("/api/books/{}/assets/{bad}", book.id))
                .body(Body::empty())
                .expect("build bad asset req");
            let status = router.clone().oneshot(req_bad).await.expect("bad resp").status();
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "expected 400 for unsafe asset path {bad}, got {status}"
            );
        }

        // Missing asset returns 404.
        let req_missing_asset = Request::builder()
            .uri(format!("/api/books/{}/assets/images/missing.png", book.id))
            .body(Body::empty())
            .expect("build missing asset req");
        assert_eq!(
            router
                .clone()
                .oneshot(req_missing_asset)
                .await
                .expect("missing asset")
                .status(),
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn chapter_content_coalesces_inline_emphasis_runs() {
        let mut b0 = Block::new("b0", BlockKind::Paragraph, "c1#0", "There was nothing so");
        b0.separator = "\n\n".to_string();
        let mut b1 = Block::new("b1", BlockKind::Paragraph, "c1#1", "very");
        b1.separator = " ".to_string();
        b1.emphasis = true;
        let mut b2 = Block::new(
            "b2",
            BlockKind::Paragraph,
            "c1#2",
            "remarkable in that.",
        );
        b2.separator = " ".to_string();
        let ch1 = Chapter::from_blocks("Chapter 1", vec![b0, b1, b2]);
        let doc = Document::new("Emphasis Test", "EPUB", vec![ch1]);
        let epub = write_epub_bytes(&doc).expect("write epub");

        let tmp = TempDir::new().expect("tempdir");
        let lib = Library::create(tmp.path().join("lib"))
            .await
            .expect("create library");
        let epub_path = tmp.path().join("emphasis.epub");
        fs::write(&epub_path, &epub).expect("write emphasis.epub");
        let mut new_book = NewBook::new("Emphasis Test");
        new_book.format_files = vec![epub_path];
        let book = lib.add_book(new_book).await.expect("add book");

        let router = build_router(AppState::new(lib, "Test"));

        let req_content = Request::builder()
            .uri(format!("/api/books/{}/chapters/0", book.id))
            .body(Body::empty())
            .expect("build content req");
        let resp_content = router.clone().oneshot(req_content).await.expect("chapters/0");
        assert_eq!(resp_content.status(), StatusCode::OK);
        let body = to_bytes(resp_content.into_body(), 1024 * 1024)
            .await
            .expect("body");
        let parsed: ChapterContentResponse = serde_json::from_slice(&body).expect("json");
        assert_eq!(parsed.blocks.len(), 1);
        assert_eq!(
            parsed.blocks[0].text,
            "There was nothing so very remarkable in that."
        );
        assert_eq!(
            parsed.blocks[0].html.as_deref(),
            Some("There was nothing so <em>very</em> remarkable in that.")
        );

        let req_list = Request::builder()
            .uri(format!("/api/books/{}/chapters", book.id))
            .body(Body::empty())
            .expect("build list req");
        let resp_list = router.oneshot(req_list).await.expect("chapters list");
        assert_eq!(resp_list.status(), StatusCode::OK);
        let list_body = to_bytes(resp_list.into_body(), 1024 * 1024)
            .await
            .expect("list body");
        let list_json: serde_json::Value = serde_json::from_slice(&list_body).expect("list json");
        assert_eq!(
            list_json["chapters"][0]["block_count"].as_u64(),
            Some(parsed.blocks.len() as u64)
        );
    }

    #[test]
    fn epub_asset_cache_enforces_entry_and_byte_limits() {
        let cache = EpubAssetCache::new(3, 10);
        let make = |name: &str, bytes: &[u8]| {
            let key = (PathBuf::from("/lib/book.epub"), 100, 1, name.to_string());
            let val = CachedEpubAsset {
                bytes: Arc::new(bytes.to_vec()),
                mime: "image/png",
                etag: format!("\"{name}\""),
            };
            (key, val)
        };

        let (k1, v1) = make("a", &[1, 2, 3, 4]);
        let (k2, v2) = make("b", &[5, 6, 7, 8]);
        let (k3, v3) = make("c", &[9, 10]);
        cache.insert(k1.clone(), v1);
        cache.insert(k2.clone(), v2);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 8);

        // Touch k1 so k2 becomes LRU.
        assert!(cache.get(&k1).is_some());

        // Inserting k3 (2 bytes) fits in 10 bytes with both k1 and k2 (4+4+2=10).
        cache.insert(k3.clone(), v3);
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.total_bytes(), 10);

        // Inserting k4 (3 bytes) evicts LRU (k2, 4 bytes) to fit byte budget (4+2+3=9).
        let (k4, v4) = make("d", &[11, 12, 13]);
        cache.insert(k4.clone(), v4);
        assert!(cache.get(&k2).is_none());
        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k3).is_some());
        assert!(cache.get(&k4).is_some());
        assert_eq!(cache.total_bytes(), 9);

        // Entry larger than max_bytes is skipped.
        let (k_big, v_big) = make("big", &[0; 11]);
        cache.insert(k_big.clone(), v_big);
        assert!(cache.get(&k_big).is_none());
        assert_eq!(cache.len(), 3);
    }

    #[tokio::test]
    async fn api_book_asset_returns_etag_304_with_security_headers() {
        let tmp = TempDir::new().expect("tempdir");
        let lib = Library::create(tmp.path().join("lib"))
            .await
            .expect("create library");
        let epub_path = tmp.path().join("alice.epub");
        fs::write(&epub_path, sample_epub_with_image()).expect("write alice.epub");
        let mut new_book = NewBook::new("Alice");
        new_book.format_files = vec![epub_path];
        let book = lib.add_book(new_book).await.expect("add book");

        let state = AppState::new(lib, "Test");
        let router = build_router(state.clone());
        let uri = format!("/api/books/{}/assets/images/rabbit.png", book.id);

        let resp1 = router
            .clone()
            .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
            .await
            .expect("first asset resp");
        assert_eq!(resp1.status(), StatusCode::OK);
        assert_eq!(state.epub_assets.len(), 1);
        let etag = resp1
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .expect("ETag header")
            .to_string();
        assert_eq!(
            resp1
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            resp1
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("sandbox; default-src 'none'")
        );
        assert_eq!(
            resp1
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("private, max-age=3600")
        );

        let resp2 = router
            .oneshot(
                Request::builder()
                    .uri(&uri)
                    .header(header::IF_NONE_MATCH, &etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("304 asset resp");
        assert_eq!(resp2.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(
            resp2.headers().get(header::ETAG).and_then(|v| v.to_str().ok()),
            Some(etag.as_str())
        );
        assert_eq!(
            resp2
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            resp2
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("sandbox; default-src 'none'")
        );
        assert_eq!(
            resp2
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("private, max-age=3600")
        );
        let body = to_bytes(resp2.into_body(), 1024).await.expect("304 body");
        assert!(body.is_empty());
    }
}
