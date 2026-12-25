//! Typed HTTP + SSE API client backed by `gloo-net` and `web_sys::EventSource`.
//! Supports same-origin cookie sessions in browsers and configurable `server_base_url` + Bearer JWT
//! for Tauri Desktop / Android / iOS clients.

use gloo_net::http::{Request, Response};
use serde::Serialize;
use serde::de::DeserializeOwned;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{EventSource, EventSourceInit, MessageEvent, RequestCredentials};

use crate::api_types::{
    AiRuntimeConfig, AnalyzeScriptRequestDto, AnnotationsListResponseDto, ApplyResearchRequestDto,
    ApplyResearchResponseDto, AuthResponse, BookCategoriesResponseDto, BookMetadataPatch,
    BookRecordDto, BookSearchResponseDto, BooksListResponse, CastConfigDto,
    CategoriesListResponseDto, CategoryNoteDto, CategorySingleResponseDto,
    ChapterStateRequestDto, ChapterStateResponseDto,
    ChapterSummaryDto, ChaptersResponse, ClonedVoiceResponseDto, ComicManifestDto,
    CoverApplyRequestDto, CoverApplyResponseDto, CoverGenerateRequestDto,
    CoverGenerateResponseDto, CreateAnnotationRequest, CreateAnnotationResponseDto,
    CreateCategoryRequestDto, CreateClonedVoiceRequest, CreateMediaServerRequestDto,
    CreateTrackerLinkRequestDto, DeleteAnnotationResponseDto, DeleteNoteResponseDto,
    DeleteSavedSearchResponseDto, DeletedResponseDto, DiscoverCalibreResponseDto,
    EnrichGapsRequestDto, EnrichGapsResponseDto, EpubEditorCheckResponseDto,
    EpubEditorFileResponseDto, EpubEditorFilesResponseDto, EpubEditorSaveRequestDto,
    EpubEditorSaveResponseDto, ErrorResponse, ExportNfoRequestDto, ExportNfoResponseDto,
    FictionaryResponseDto, FullBackupCreateRequestDto, FullBackupPathRequestDto,
    FullBackupReportDto, FullBackupRestoreRequestDto, FullBackupSummaryDto,
    FullBackupVerificationDto, FullRestoreReportDto, GlobalAnnotationsResponseDto, HealthResponse,
    ImportMihonLocalRequestDto, ImportMihonLocalResponseDto, LanguagesResponseDto,
    LibrariesListResponseDto, LibraryHealthReportDto, LocaleBundleResponseDto, LoginRequest,
    MarkSeriesChaptersRequestDto, MarkSeriesChaptersResponseDto, MeResponse,
    MediaServerItemsResponseDto, MediaServerSingleResponseDto, MediaServersListResponseDto,
    MediaSyncReportDto, MediaSyncRequestDto, MigrateExecuteRequestDto, MigratePlanRequestDto,
    MigrationPlanDto, MihonBackupBundleDto, MihonCategoryDto, MihonRestoreResponseDto,
    ModelStatusDto, ModelsApiResponse, NotesListResponseDto, PositionsResponse,
    PronunciationsConfigDto, RandomBookResponseDto, ReadAlongBundleDto, RegisterRequest,
    ResearchBookRequestDto, ResearchBookResponseDto, RevisionResponseDto, SavedSearchDto,
    SavedSearchesResponseDto, SelectTakeRequest, SeriesDetailResponseDto, SeriesListResponseDto,
    ServerProbeResultDto, SetBookCategoriesRequestDto, SimilarBooksResponseDto,
    StartStudioJobRequest, StartStudioJobResponse, StudioChunksResponse, StudioEventDto,
    SubmitRevisionPayload, SwitchLibraryRequestDto, SwitchReportDto, TagBrowserResponseDto,
    TagMapperRequestDto, TagMapperResponseDto, TemplateTestRequestDto, TemplateTestResponseDto,
    TrackerLinkDto, TrackerLinksResponseDto, TrackerServicesResponseDto,
    TrackerSingleResponseDto, TranslateBookRequestDto,
    TranslationResponseDto, TtsSpeakRequestDto, UpdateCategoryRequestDto,
    UpdateTrackerLinkRequestDto, UpsertNoteRequestDto, UpsertPositionRequest,
    UpsertPositionResponse, VoicePreviewRequestDto, VoiceProfileDto, VoicePromptsResponseDto,
    VoiceSampleInput, VoicesApiResponse, VramResidencyPolicy, comic_page_url,
};
use crate::format::normalize_base_url;
use crate::tauri_bridge;

/// Client configuration shared across requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiClient {
    pub base_url: String,
    pub token: Option<String>,
}

impl ApiClient {
    pub fn new(base_url: String, token: Option<String>) -> Self {
        Self {
            base_url: normalize_base_url(&base_url),
            token: token.filter(|t| !t.trim().is_empty()),
        }
    }

    pub fn api_base_url(&self) -> &str {
        &self.base_url
    }

    pub fn with_api_base_url(mut self, base_url: &str) -> Self {
        self.base_url = normalize_base_url(base_url);
        self
    }

    pub fn url(&self, path: &str) -> String {
        tauri_bridge::resolve_api_url(&self.base_url, path)
    }

    /// Returns `true` only when running inside Tauri with no HTTP server base URL configured
    /// (pure offline mobile mode). When an HTTP base URL is active (embedded desktop loopback
    /// server or remote server), all calls route through HTTP so every endpoint shares one state.
    fn use_tauri_ipc_fallback(&self) -> bool {
        tauri_bridge::is_tauri_runtime() && self.base_url.trim().is_empty()
    }

    fn credentials_mode(&self) -> RequestCredentials {
        if self.base_url.is_empty() {
            RequestCredentials::SameOrigin
        } else {
            RequestCredentials::Include
        }
    }

    fn apply_auth(&self, req: gloo_net::http::RequestBuilder) -> gloo_net::http::RequestBuilder {
        let req = req.credentials(self.credentials_mode());
        if let Some(token) = &self.token {
            req.header("Authorization", &format!("Bearer {token}"))
        } else {
            req
        }
    }

    async fn parse_response<T: DeserializeOwned>(resp: Response) -> Result<T, String> {
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| format!("Failed reading response body: {e}"))?;
        if (200..300).contains(&status) {
            serde_json::from_str::<T>(&text)
                .map_err(|e| format!("Invalid JSON response ({status}): {e}"))
        } else if let Ok(err) = serde_json::from_str::<ErrorResponse>(&text) {
            Err(format!("HTTP {status}: {}", err.error))
        } else if text.trim().is_empty() {
            Err(format!("HTTP {status}"))
        } else {
            Err(format!("HTTP {status}: {text}"))
        }
    }

    async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let resp = self
            .apply_auth(Request::get(&self.url(path)))
            .send()
            .await
            .map_err(|e| format!("Network error: {e}"))?;
        Self::parse_response(resp).await
    }

    async fn post_json<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, String> {
        let req = self
            .apply_auth(Request::post(&self.url(path)))
            .json(body)
            .map_err(|e| format!("Request serialization failed: {e}"))?;
        let resp = req
            .send()
            .await
            .map_err(|e| format!("Network error: {e}"))?;
        Self::parse_response(resp).await
    }

    async fn post_empty<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let resp = self
            .apply_auth(Request::post(&self.url(path)))
            .send()
            .await
            .map_err(|e| format!("Network error: {e}"))?;
        Self::parse_response(resp).await
    }

    async fn put_json<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, String> {
        let req = self
            .apply_auth(Request::put(&self.url(path)))
            .json(body)
            .map_err(|e| format!("Request serialization failed: {e}"))?;
        let resp = req
            .send()
            .await
            .map_err(|e| format!("Network error: {e}"))?;
        Self::parse_response(resp).await
    }

    async fn patch_json<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, String> {
        let req = self
            .apply_auth(Request::patch(&self.url(path)))
            .json(body)
            .map_err(|e| format!("Request serialization failed: {e}"))?;
        let resp = req
            .send()
            .await
            .map_err(|e| format!("Network error: {e}"))?;
        Self::parse_response(resp).await
    }

    async fn delete_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let resp = self
            .apply_auth(Request::delete(&self.url(path)))
            .send()
            .await
            .map_err(|e| format!("Network error: {e}"))?;
        Self::parse_response(resp).await
    }

    async fn get_text(&self, path: &str) -> Result<String, String> {
        let resp = self
            .apply_auth(Request::get(&self.url(path)))
            .send()
            .await
            .map_err(|e| format!("Network error: {e}"))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| format!("Failed reading response body: {e}"))?;
        if (200..300).contains(&status) {
            Ok(text)
        } else if let Ok(err) = serde_json::from_str::<ErrorResponse>(&text) {
            Err(format!("HTTP {status}: {}", err.error))
        } else {
            Err(format!("HTTP {status}: {text}"))
        }
    }

    async fn post_bytes<B: Serialize>(&self, path: &str, body: &B) -> Result<Vec<u8>, String> {
        let req = self
            .apply_auth(Request::post(&self.url(path)))
            .json(body)
            .map_err(|e| format!("Request serialization failed: {e}"))?;
        let resp = req
            .send()
            .await
            .map_err(|e| format!("Network error: {e}"))?;
        let status = resp.status();
        if (200..300).contains(&status) {
            resp.binary()
                .await
                .map_err(|e| format!("Failed reading audio bytes: {e}"))
        } else {
            let text = resp.text().await.unwrap_or_default();
            if let Ok(err) = serde_json::from_str::<ErrorResponse>(&text) {
                Err(format!("HTTP {status}: {}", err.error))
            } else {
                Err(format!("HTTP {status}: {text}"))
            }
        }
    }

    async fn get_bytes(&self, path: &str) -> Result<Vec<u8>, String> {
        let resp = self
            .apply_auth(Request::get(&self.url(path)))
            .send()
            .await
            .map_err(|e| format!("Network error: {e}"))?;
        let status = resp.status();
        if (200..300).contains(&status) {
            resp.binary()
                .await
                .map_err(|e| format!("Failed reading binary response: {e}"))
        } else {
            let text = resp.text().await.unwrap_or_default();
            if let Ok(err) = serde_json::from_str::<ErrorResponse>(&text) {
                Err(format!("HTTP {status}: {}", err.error))
            } else {
                Err(format!("HTTP {status}: {text}"))
            }
        }
    }

    // ---- Health & Auth ----

    pub async fn health(&self) -> Result<HealthResponse, String> {
        self.get_json("/api/health").await
    }

    pub async fn login(&self, username: &str, password: &str) -> Result<AuthResponse, String> {
        self.post_json(
            "/api/auth/login",
            &LoginRequest {
                username: username.to_string(),
                password: password.to_string(),
            },
        )
        .await
    }

    pub async fn register(&self, username: &str, password: &str) -> Result<AuthResponse, String> {
        self.post_json(
            "/api/auth/register",
            &RegisterRequest {
                username: username.to_string(),
                password: password.to_string(),
                role: None,
            },
        )
        .await
    }

    pub async fn me(&self) -> Result<MeResponse, String> {
        self.get_json("/api/auth/me").await
    }

    pub async fn logout(&self) -> Result<(), String> {
        let _ = self
            .apply_auth(Request::post(&self.url("/api/auth/logout")))
            .send()
            .await
            .map_err(|e| format!("Network error: {e}"))?;
        Ok(())
    }

    // ---- Library ----

    pub async fn list_books(&self, query: Option<&str>) -> Result<BooksListResponse, String> {
        let trimmed = query.map(str::trim).filter(|q| !q.is_empty());
        if self.use_tauri_ipc_fallback() {
            let books: Vec<BookRecordDto> = match trimmed {
                Some(q) => {
                    tauri_bridge::invoke(
                        tauri_bridge::CMD_SEARCH_BOOKS,
                        &serde_json::json!({ "query": q }),
                    )
                    .await?
                }
                None => tauri_bridge::invoke_empty(tauri_bridge::CMD_LIST_BOOKS).await?,
            };
            let total = books.len();
            return Ok(BooksListResponse { books, total });
        }
        let path = match trimmed {
            Some(q) => format!("/api/books?q={}", urlencoding::encode(q)),
            None => "/api/books".to_string(),
        };
        self.get_json(&path).await
    }

    pub async fn get_book(&self, book_id: i64) -> Result<BookRecordDto, String> {
        self.get_json(&format!("/api/books/{book_id}")).await
    }

    pub async fn update_book_metadata(
        &self,
        book_id: i64,
        patch: &BookMetadataPatch,
    ) -> Result<BookRecordDto, String> {
        self.patch_json(&format!("/api/books/{book_id}"), patch)
            .await
    }

    pub async fn book_chapters(&self, book_id: i64) -> Result<ChaptersResponse, String> {
        if self.use_tauri_ipc_fallback() {
            let chapters: Vec<ChapterSummaryDto> = tauri_bridge::invoke(
                tauri_bridge::CMD_GET_CHAPTERS,
                &serde_json::json!({ "bookId": book_id }),
            )
            .await?;
            return Ok(ChaptersResponse {
                book_id,
                format: "TAURI_IPC".to_string(),
                chapters,
            });
        }
        self.get_json(&format!("/api/books/{book_id}/chapters"))
            .await
    }

    pub async fn book_readalong(
        &self,
        book_id: i64,
        edition: &str,
    ) -> Result<ReadAlongBundleDto, String> {
        self.get_json(&format!(
            "/api/books/{book_id}/readalong?edition={}",
            urlencoding::encode(edition)
        ))
        .await
    }

    pub fn cover_url(&self, book_id: i64) -> String {
        self.url(&format!("/api/books/{book_id}/cover"))
    }

    pub fn format_url(&self, book_id: i64, fmt: &str) -> String {
        self.url(&format!(
            "/api/books/{book_id}/format/{}",
            urlencoding::encode(fmt)
        ))
    }

    // ---- Whispersync ----

    pub async fn get_positions(&self, book_uuid: &str) -> Result<PositionsResponse, String> {
        self.get_json(&format!(
            "/api/sync/position/{}",
            urlencoding::encode(book_uuid)
        ))
        .await
    }

    pub async fn put_position(
        &self,
        book_uuid: &str,
        req: &UpsertPositionRequest,
    ) -> Result<UpsertPositionResponse, String> {
        self.put_json(
            &format!("/api/sync/position/{}", urlencoding::encode(book_uuid)),
            req,
        )
        .await
    }

    // ---- Annotations, In-Book Search & Spoiler-Safe Fictionary ----

    pub async fn list_annotations(
        &self,
        book_id: i64,
    ) -> Result<AnnotationsListResponseDto, String> {
        self.get_json(&format!("/api/books/{book_id}/annotations"))
            .await
    }

    pub async fn create_annotation(
        &self,
        book_id: i64,
        req: &CreateAnnotationRequest,
    ) -> Result<CreateAnnotationResponseDto, String> {
        self.post_json(&format!("/api/books/{book_id}/annotations"), req)
            .await
    }

    pub async fn delete_annotation(
        &self,
        book_id: i64,
        ann_id: i64,
    ) -> Result<DeleteAnnotationResponseDto, String> {
        self.delete_json(&format!("/api/books/{book_id}/annotations/{ann_id}"))
            .await
    }

    pub async fn export_annotations_md(&self, book_id: i64) -> Result<String, String> {
        self.get_text(&format!("/api/books/{book_id}/annotations/export.md"))
            .await
    }

    pub async fn search_book(
        &self,
        book_id: i64,
        query: &str,
    ) -> Result<BookSearchResponseDto, String> {
        self.get_json(&format!(
            "/api/books/{book_id}/search?q={}",
            urlencoding::encode(query)
        ))
        .await
    }

    pub async fn fictionary_lookup(
        &self,
        book_id: i64,
        query: &str,
        max_chapter: usize,
    ) -> Result<FictionaryResponseDto, String> {
        self.get_json(&format!(
            "/api/books/{book_id}/fictionary?q={}&max_chapter={max_chapter}",
            urlencoding::encode(query)
        ))
        .await
    }

    // ---- Studio ----

    pub async fn start_studio_job(
        &self,
        book_id: i64,
        req: &StartStudioJobRequest,
    ) -> Result<StartStudioJobResponse, String> {
        self.post_json(&format!("/api/books/{book_id}/audiobook/jobs"), req)
            .await
    }

    pub async fn get_studio_chunks(
        &self,
        book_id: i64,
        job_id: &str,
    ) -> Result<StudioChunksResponse, String> {
        self.get_json(&format!(
            "/api/books/{book_id}/audiobook/jobs/{}/chunks",
            urlencoding::encode(job_id)
        ))
        .await
    }

    pub async fn submit_revision(
        &self,
        book_id: i64,
        job_id: &str,
        payload: &SubmitRevisionPayload,
    ) -> Result<RevisionResponseDto, String> {
        self.post_json(
            &format!(
                "/api/books/{book_id}/audiobook/jobs/{}/revisions",
                urlencoding::encode(job_id)
            ),
            payload,
        )
        .await
    }

    pub async fn select_take(
        &self,
        book_id: i64,
        job_id: &str,
        chunk_id: &str,
        take_index: usize,
    ) -> Result<serde_json::Value, String> {
        if self.use_tauri_ipc_fallback() {
            return tauri_bridge::invoke(
                tauri_bridge::CMD_SELECT_CHUNK_TAKE,
                &serde_json::json!({
                    "jobId": job_id,
                    "chunkId": chunk_id,
                    "takeIndex": take_index,
                }),
            )
            .await;
        }
        self.post_json(
            &format!(
                "/api/books/{book_id}/audiobook/jobs/{}/chunks/{}/select-take",
                urlencoding::encode(job_id),
                urlencoding::encode(chunk_id)
            ),
            &SelectTakeRequest { take_index },
        )
        .await
    }

    pub async fn studio_undo(
        &self,
        book_id: i64,
        job_id: &str,
    ) -> Result<serde_json::Value, String> {
        if self.use_tauri_ipc_fallback() {
            return tauri_bridge::invoke(
                tauri_bridge::CMD_STUDIO_UNDO,
                &serde_json::json!({ "jobId": job_id }),
            )
            .await;
        }
        self.post_empty(&format!(
            "/api/books/{book_id}/audiobook/jobs/{}/undo",
            urlencoding::encode(job_id)
        ))
        .await
    }

    pub async fn studio_redo(
        &self,
        book_id: i64,
        job_id: &str,
    ) -> Result<serde_json::Value, String> {
        if self.use_tauri_ipc_fallback() {
            return tauri_bridge::invoke(
                tauri_bridge::CMD_STUDIO_REDO,
                &serde_json::json!({ "jobId": job_id }),
            )
            .await;
        }
        self.post_empty(&format!(
            "/api/books/{book_id}/audiobook/jobs/{}/redo",
            urlencoding::encode(job_id)
        ))
        .await
    }

    pub async fn get_cast(&self, book_id: i64) -> Result<CastConfigDto, String> {
        self.get_json(&format!("/api/books/{book_id}/audiobook/cast"))
            .await
    }

    pub async fn put_cast(
        &self,
        book_id: i64,
        cfg: &CastConfigDto,
    ) -> Result<CastConfigDto, String> {
        self.put_json(&format!("/api/books/{book_id}/audiobook/cast"), cfg)
            .await
    }

    pub async fn get_pronunciations(
        &self,
        book_id: i64,
    ) -> Result<PronunciationsConfigDto, String> {
        self.get_json(&format!("/api/books/{book_id}/audiobook/pronunciations"))
            .await
    }

    pub async fn put_pronunciations(
        &self,
        book_id: i64,
        cfg: &PronunciationsConfigDto,
    ) -> Result<PronunciationsConfigDto, String> {
        self.put_json(
            &format!("/api/books/{book_id}/audiobook/pronunciations"),
            cfg,
        )
        .await
    }

    // ---- AI Config, VRAM Residency Policy, Voices & Automated Model Download Manager ----

    pub async fn get_ai_config(&self) -> Result<AiRuntimeConfig, String> {
        if self.use_tauri_ipc_fallback() {
            return tauri_bridge::invoke_empty(tauri_bridge::CMD_GET_AI_CONFIG).await;
        }
        self.get_json("/api/ai/config").await
    }

    pub async fn put_ai_config(&self, cfg: &AiRuntimeConfig) -> Result<AiRuntimeConfig, String> {
        if self.use_tauri_ipc_fallback() {
            return tauri_bridge::invoke(
                tauri_bridge::CMD_SET_AI_CONFIG,
                &serde_json::json!({ "config": cfg }),
            )
            .await;
        }
        self.put_json("/api/ai/config", cfg).await
    }

    pub async fn get_vram_policy(&self) -> Result<VramResidencyPolicy, String> {
        if self.use_tauri_ipc_fallback() {
            return tauri_bridge::invoke_empty(tauri_bridge::CMD_GET_VRAM_POLICY).await;
        }
        Ok(self.get_ai_config().await?.vram_policy)
    }

    pub async fn set_vram_policy(
        &self,
        policy: VramResidencyPolicy,
    ) -> Result<AiRuntimeConfig, String> {
        if self.use_tauri_ipc_fallback() {
            return tauri_bridge::invoke(
                tauri_bridge::CMD_SET_VRAM_POLICY,
                &serde_json::json!({ "policy": policy }),
            )
            .await;
        }
        let mut cfg = self.get_ai_config().await?;
        cfg.vram_policy = policy;
        self.put_ai_config(&cfg).await
    }

    pub async fn list_ai_models(&self) -> Result<Vec<ModelStatusDto>, String> {
        if self.use_tauri_ipc_fallback() {
            return tauri_bridge::invoke_empty(tauri_bridge::CMD_LIST_MODELS).await;
        }
        let resp: ModelsApiResponse = self.get_json("/api/ai/models").await?;
        Ok(resp.into_vec())
    }

    pub async fn download_ai_model(&self, model_id: &str) -> Result<serde_json::Value, String> {
        self.post_empty(&format!(
            "/api/ai/models/{}/download",
            urlencoding::encode(model_id)
        ))
        .await
    }

    pub async fn list_ai_voices(&self) -> Result<Vec<VoiceProfileDto>, String> {
        if self.use_tauri_ipc_fallback() {
            return tauri_bridge::invoke_empty(tauri_bridge::CMD_LIST_VOICES).await;
        }
        let resp: VoicesApiResponse = self.get_json("/api/ai/voices").await?;
        Ok(resp.into_vec())
    }

    // ---- AI Research & Cover Studio (#156) ----

    pub async fn get_book_gaps(&self, book_id: i64) -> Result<calibre_studio::MetadataGapReport, String> {
        self.get_json(&format!("/api/books/{book_id}/gaps")).await
    }

    pub async fn research_book(
        &self,
        book_id: i64,
        req: &ResearchBookRequestDto,
    ) -> Result<ResearchBookResponseDto, String> {
        self.post_json(&format!("/api/books/{book_id}/research"), req)
            .await
    }

    pub async fn apply_book_research(
        &self,
        book_id: i64,
        req: &ApplyResearchRequestDto,
    ) -> Result<ApplyResearchResponseDto, String> {
        self.post_json(&format!("/api/books/{book_id}/research/apply"), req)
            .await
    }

    pub async fn generate_book_cover(
        &self,
        book_id: i64,
        req: &CoverGenerateRequestDto,
    ) -> Result<CoverGenerateResponseDto, String> {
        self.post_json(&format!("/api/books/{book_id}/cover/generate"), req)
            .await
    }

    pub async fn apply_book_cover(
        &self,
        book_id: i64,
        req: &CoverApplyRequestDto,
    ) -> Result<CoverApplyResponseDto, String> {
        self.post_json(&format!("/api/books/{book_id}/cover/apply"), req)
            .await
    }

    pub async fn enrich_library_gaps(
        &self,
        req: &EnrichGapsRequestDto,
    ) -> Result<EnrichGapsResponseDto, String> {
        self.post_json("/api/library/enrich-gaps", req).await
    }

    // ---- Dual-Engine Voice Cloning & Neural Read-Aloud ----

    pub async fn get_voice_prompts(&self) -> Result<VoicePromptsResponseDto, String> {
        self.get_json("/api/ai/voices/prompts").await
    }

    pub async fn clone_voice(
        &self,
        req: &CreateClonedVoiceRequest,
    ) -> Result<ClonedVoiceResponseDto, String> {
        self.post_json("/api/ai/voices/clone", req).await
    }

    pub async fn add_voice_sample(
        &self,
        voice_id: &str,
        sample: &VoiceSampleInput,
    ) -> Result<ClonedVoiceResponseDto, String> {
        self.post_json(
            &format!("/api/ai/voices/{}/samples", urlencoding::encode(voice_id)),
            sample,
        )
        .await
    }

    pub async fn preview_voice_wav(
        &self,
        voice_id: &str,
        req: &VoicePreviewRequestDto,
    ) -> Result<Vec<u8>, String> {
        self.post_bytes(
            &format!("/api/ai/voices/{}/preview", urlencoding::encode(voice_id)),
            req,
        )
        .await
    }

    pub async fn delete_voice(&self, voice_id: &str) -> Result<DeletedResponseDto, String> {
        self.delete_json(&format!("/api/ai/voices/{}", urlencoding::encode(voice_id)))
            .await
    }

    pub async fn tts_speak_wav(&self, req: &TtsSpeakRequestDto) -> Result<Vec<u8>, String> {
        self.post_bytes("/api/tts/speak", req).await
    }

    // ---- Home Media Servers (Plex, Jellyfin, Emby, ABS, Kavita, Komga) ----

    pub async fn list_media_servers(&self) -> Result<MediaServersListResponseDto, String> {
        self.get_json("/api/media-servers").await
    }

    pub async fn create_media_server(
        &self,
        req: &CreateMediaServerRequestDto,
    ) -> Result<MediaServerSingleResponseDto, String> {
        self.post_json("/api/media-servers", req).await
    }

    pub async fn delete_media_server(&self, server_id: &str) -> Result<DeletedResponseDto, String> {
        self.delete_json(&format!(
            "/api/media-servers/{}",
            urlencoding::encode(server_id)
        ))
        .await
    }

    pub async fn test_media_server(&self, server_id: &str) -> Result<ServerProbeResultDto, String> {
        self.post_empty(&format!(
            "/api/media-servers/{}/test",
            urlencoding::encode(server_id)
        ))
        .await
    }

    pub async fn list_media_server_items(
        &self,
        server_id: &str,
    ) -> Result<MediaServerItemsResponseDto, String> {
        self.get_json(&format!(
            "/api/media-servers/{}/items",
            urlencoding::encode(server_id)
        ))
        .await
    }

    pub async fn sync_media_server(
        &self,
        server_id: &str,
        req: &MediaSyncRequestDto,
    ) -> Result<MediaSyncReportDto, String> {
        self.post_json(
            &format!("/api/media-servers/{}/sync", urlencoding::encode(server_id)),
            req,
        )
        .await
    }

    pub async fn export_media_server_nfo(
        &self,
        server_id: &str,
        req: &ExportNfoRequestDto,
    ) -> Result<ExportNfoResponseDto, String> {
        self.post_json(
            &format!(
                "/api/media-servers/{}/export-nfo",
                urlencoding::encode(server_id)
            ),
            req,
        )
        .await
    }

    // ---- Global i18n & Gemini Parallel Translation ----

    pub async fn list_languages(&self) -> Result<LanguagesResponseDto, String> {
        self.get_json("/api/i18n/languages").await
    }

    pub async fn get_i18n_bundle(&self, lang: &str) -> Result<LocaleBundleResponseDto, String> {
        self.get_json(&format!("/api/i18n/bundle/{}", urlencoding::encode(lang)))
            .await
    }

    pub async fn translate_book_passage(
        &self,
        book_id: i64,
        req: &TranslateBookRequestDto,
    ) -> Result<TranslationResponseDto, String> {
        self.post_json(&format!("/api/books/{book_id}/translate"), req)
            .await
    }

    pub async fn analyze_script(
        &self,
        text: &str,
    ) -> Result<calibre_i18n::ScriptAnalysis, String> {
        self.post_json(
            "/api/i18n/analyze-script",
            &AnalyzeScriptRequestDto {
                text: text.to_string(),
            },
        )
        .await
    }

    // ---- Calibre Parity Tools ----

    pub async fn get_tag_browser(&self) -> Result<TagBrowserResponseDto, String> {
        self.get_json("/api/library/tag-browser").await
    }

    pub async fn list_saved_searches(&self) -> Result<SavedSearchesResponseDto, String> {
        self.get_json("/api/library/saved-searches").await
    }

    pub async fn save_search(&self, req: &SavedSearchDto) -> Result<SavedSearchDto, String> {
        self.post_json("/api/library/saved-searches", req).await
    }

    pub async fn delete_saved_search(
        &self,
        name: &str,
    ) -> Result<DeleteSavedSearchResponseDto, String> {
        self.delete_json(&format!(
            "/api/library/saved-searches/{}",
            urlencoding::encode(name)
        ))
        .await
    }

    pub async fn apply_tag_mapper(
        &self,
        req: &TagMapperRequestDto,
    ) -> Result<TagMapperResponseDto, String> {
        self.post_json("/api/library/tag-mapper", req).await
    }

    pub async fn fetch_catalog_bytes(&self, format: &str) -> Result<Vec<u8>, String> {
        self.get_bytes(&format!(
            "/api/library/catalog?format={}",
            urlencoding::encode(format)
        ))
        .await
    }

    pub fn catalog_url(&self, format: &str) -> String {
        self.url(&format!(
            "/api/library/catalog?format={}",
            urlencoding::encode(format)
        ))
    }

    pub async fn check_library(&self) -> Result<LibraryHealthReportDto, String> {
        self.post_empty("/api/library/check").await
    }

    pub async fn list_global_annotations(&self) -> Result<GlobalAnnotationsResponseDto, String> {
        self.get_json("/api/annotations").await
    }

    pub async fn find_similar_books(&self, book_id: i64) -> Result<SimilarBooksResponseDto, String> {
        self.get_json(&format!("/api/books/{book_id}/similar"))
            .await
    }

    pub async fn random_book(&self) -> Result<RandomBookResponseDto, String> {
        self.get_json("/api/library/random").await
    }

    pub async fn test_template(
        &self,
        req: &TemplateTestRequestDto,
    ) -> Result<TemplateTestResponseDto, String> {
        self.post_json("/api/library/template-test", req).await
    }

    pub async fn editor_list_files(
        &self,
        book_id: i64,
    ) -> Result<EpubEditorFilesResponseDto, String> {
        self.get_json(&format!("/api/books/{book_id}/editor/files"))
            .await
    }

    pub async fn editor_read_file(
        &self,
        book_id: i64,
        path: &str,
    ) -> Result<EpubEditorFileResponseDto, String> {
        self.get_json(&format!(
            "/api/books/{book_id}/editor/file?path={}",
            urlencoding::encode(path)
        ))
        .await
    }

    pub async fn editor_save_file(
        &self,
        book_id: i64,
        req: &EpubEditorSaveRequestDto,
    ) -> Result<EpubEditorSaveResponseDto, String> {
        self.put_json(&format!("/api/books/{book_id}/editor/file"), req)
            .await
    }

    pub async fn editor_check_book(
        &self,
        book_id: i64,
    ) -> Result<EpubEditorCheckResponseDto, String> {
        self.post_empty(&format!("/api/books/{book_id}/editor/check"))
            .await
    }

    // ---- M21.2 Python Calibre Switchover & Single-File Full-DB Backup ----

    pub async fn discover_python_calibre(&self) -> Result<DiscoverCalibreResponseDto, String> {
        self.get_json("/api/migrate/discover").await
    }

    pub async fn plan_migration(
        &self,
        req: &MigratePlanRequestDto,
    ) -> Result<MigrationPlanDto, String> {
        self.post_json("/api/migrate/plan", req).await
    }

    pub async fn execute_migration(
        &self,
        req: &MigrateExecuteRequestDto,
    ) -> Result<SwitchReportDto, String> {
        self.post_json("/api/migrate/execute", req).await
    }

    pub async fn create_full_backup(
        &self,
        req: &FullBackupCreateRequestDto,
    ) -> Result<FullBackupReportDto, String> {
        self.post_json("/api/library/backup/create", req).await
    }

    pub async fn download_full_backup_bytes(&self) -> Result<Vec<u8>, String> {
        self.get_bytes("/api/library/backup/download").await
    }

    pub async fn trigger_full_backup_download(&self) -> Result<usize, String> {
        let bytes = self.download_full_backup_bytes().await?;
        let len = bytes.len();
        if trigger_binary_download(
            "genesis-library-full-backup.calibre-backup.db",
            "application/vnd.sqlite3",
            &bytes,
        ) {
            Ok(len)
        } else {
            Err("Browser could not start backup file download.".to_string())
        }
    }

    pub async fn inspect_full_backup(
        &self,
        backup_path: &str,
    ) -> Result<FullBackupSummaryDto, String> {
        self.post_json(
            "/api/library/backup/inspect",
            &FullBackupPathRequestDto {
                backup_path: backup_path.to_string(),
            },
        )
        .await
    }

    pub async fn verify_full_backup(
        &self,
        backup_path: &str,
    ) -> Result<FullBackupVerificationDto, String> {
        self.post_json(
            "/api/library/backup/verify",
            &FullBackupPathRequestDto {
                backup_path: backup_path.to_string(),
            },
        )
        .await
    }

    pub async fn restore_full_backup(
        &self,
        req: &FullBackupRestoreRequestDto,
    ) -> Result<FullRestoreReportDto, String> {
        self.post_json("/api/library/backup/restore", req).await
    }

    // ---- Wave 22B Category Notes (notes.db) & Multi-Library Switcher ----

    pub async fn list_notes(
        &self,
        category: Option<&str>,
        query: Option<&str>,
    ) -> Result<NotesListResponseDto, String> {
        let mut params = Vec::new();
        if let Some(c) = category.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(format!("category={}", urlencoding::encode(c)));
        }
        if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(format!("q={}", urlencoding::encode(q)));
        }
        let path = if params.is_empty() {
            "/api/notes".to_string()
        } else {
            format!("/api/notes?{}", params.join("&"))
        };
        self.get_json(&path).await
    }

    pub async fn get_note(&self, category: &str, item: &str) -> Result<CategoryNoteDto, String> {
        self.get_json(&format!(
            "/api/notes/{}/{}",
            urlencoding::encode(category),
            urlencoding::encode(item)
        ))
        .await
    }

    pub async fn set_note(
        &self,
        category: &str,
        item: &str,
        doc: &str,
    ) -> Result<CategoryNoteDto, String> {
        self.put_json(
            &format!(
                "/api/notes/{}/{}",
                urlencoding::encode(category),
                urlencoding::encode(item)
            ),
            &UpsertNoteRequestDto {
                doc: doc.to_string(),
            },
        )
        .await
    }

    pub async fn delete_note(
        &self,
        category: &str,
        item: &str,
    ) -> Result<DeleteNoteResponseDto, String> {
        self.delete_json(&format!(
            "/api/notes/{}/{}",
            urlencoding::encode(category),
            urlencoding::encode(item)
        ))
        .await
    }

    pub async fn list_libraries(&self) -> Result<LibrariesListResponseDto, String> {
        self.get_json("/api/libraries").await
    }

    pub async fn switch_library(
        &self,
        req: &SwitchLibraryRequestDto,
    ) -> Result<LibrariesListResponseDto, String> {
        self.post_json("/api/libraries/switch", req).await
    }

    // ---- Comics / Manga Reader (M45) ----

    pub async fn comic_manifest(&self, book_id: i64) -> Result<ComicManifestDto, String> {
        self.get_json(&format!("/api/books/{book_id}/comic/manifest"))
            .await
    }

    pub fn comic_page_url(
        &self,
        book_id: i64,
        page_index: usize,
        thumb: bool,
        crop: bool,
        split: Option<&str>,
    ) -> String {
        self.url(&comic_page_url(book_id, page_index, thumb, crop, split))
    }

    // ---- Mihon Ecosystem: Categories, Series Hub, Chapter State, Trackers & Backup (M46) ----

    pub async fn list_categories(&self) -> Result<CategoriesListResponseDto, String> {
        self.get_json("/api/categories").await
    }

    pub async fn create_category(
        &self,
        req: &CreateCategoryRequestDto,
    ) -> Result<MihonCategoryDto, String> {
        let resp: CategorySingleResponseDto = self.post_json("/api/categories", req).await?;
        Ok(resp.category)
    }

    pub async fn update_category(
        &self,
        category_id: i64,
        req: &UpdateCategoryRequestDto,
    ) -> Result<MihonCategoryDto, String> {
        let resp: CategorySingleResponseDto = self
            .patch_json(&format!("/api/categories/{category_id}"), req)
            .await?;
        Ok(resp.category)
    }

    pub async fn delete_category(&self, category_id: i64) -> Result<DeletedResponseDto, String> {
        self.delete_json(&format!("/api/categories/{category_id}"))
            .await
    }

    pub async fn get_book_categories(
        &self,
        book_id: i64,
    ) -> Result<BookCategoriesResponseDto, String> {
        self.get_json(&format!("/api/books/{book_id}/categories"))
            .await
    }

    pub async fn set_book_categories(
        &self,
        book_id: i64,
        category_ids: Vec<i64>,
    ) -> Result<BookCategoriesResponseDto, String> {
        self.put_json(
            &format!("/api/books/{book_id}/categories"),
            &SetBookCategoriesRequestDto { category_ids },
        )
        .await
    }

    pub async fn list_series(&self) -> Result<SeriesListResponseDto, String> {
        self.get_json("/api/series").await
    }

    pub async fn get_series(&self, name: &str) -> Result<SeriesDetailResponseDto, String> {
        self.get_json(&format!("/api/series/{}", urlencoding::encode(name)))
            .await
    }

    pub async fn mark_series_chapters(
        &self,
        name: &str,
        req: &MarkSeriesChaptersRequestDto,
    ) -> Result<MarkSeriesChaptersResponseDto, String> {
        self.post_json(
            &format!("/api/series/{}/mark-chapters", urlencoding::encode(name)),
            req,
        )
        .await
    }

    pub async fn post_chapter_state(
        &self,
        book_id: i64,
        req: &ChapterStateRequestDto,
    ) -> Result<ChapterStateResponseDto, String> {
        self.post_json(&format!("/api/books/{book_id}/chapter-state"), req)
            .await
    }

    pub async fn list_tracker_services(&self) -> Result<TrackerServicesResponseDto, String> {
        self.get_json("/api/trackers/services").await
    }

    pub async fn list_book_trackers(
        &self,
        book_id: i64,
    ) -> Result<TrackerLinksResponseDto, String> {
        self.get_json(&format!("/api/books/{book_id}/trackers"))
            .await
    }

    pub async fn create_book_tracker(
        &self,
        book_id: i64,
        req: &CreateTrackerLinkRequestDto,
    ) -> Result<TrackerLinkDto, String> {
        let resp: TrackerSingleResponseDto = self
            .post_json(&format!("/api/books/{book_id}/trackers"), req)
            .await?;
        Ok(resp.tracker)
    }

    pub async fn update_book_tracker(
        &self,
        book_id: i64,
        tracker_id: i64,
        req: &UpdateTrackerLinkRequestDto,
    ) -> Result<TrackerLinkDto, String> {
        let resp: TrackerSingleResponseDto = self
            .patch_json(&format!("/api/books/{book_id}/trackers/{tracker_id}"), req)
            .await?;
        Ok(resp.tracker)
    }

    pub async fn delete_book_tracker(
        &self,
        book_id: i64,
        tracker_id: i64,
    ) -> Result<DeletedResponseDto, String> {
        self.delete_json(&format!("/api/books/{book_id}/trackers/{tracker_id}"))
            .await
    }

    pub async fn import_mihon_local(
        &self,
        req: &ImportMihonLocalRequestDto,
    ) -> Result<ImportMihonLocalResponseDto, String> {
        self.post_json("/api/library/import-mihon-local", req).await
    }

    pub async fn export_mihon_backup(&self) -> Result<MihonBackupBundleDto, String> {
        self.get_json("/api/mihon/backup").await
    }

    pub async fn restore_mihon_backup(
        &self,
        bundle: &MihonBackupBundleDto,
    ) -> Result<MihonRestoreResponseDto, String> {
        self.post_json("/api/mihon/restore", bundle).await
    }
}

/// Triggers a browser download for arbitrary binary bytes (e.g., `.calibre-backup.db`).
pub fn trigger_binary_download(filename: &str, mime: &str, bytes: &[u8]) -> bool {
    let Some(win) = web_sys::window() else {
        return false;
    };
    let Some(doc) = win.document() else {
        return false;
    };
    let array = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::of1(&array.into());
    let bag = web_sys::BlobPropertyBag::new();
    bag.set_type(mime);
    let Ok(blob) = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &bag) else {
        return false;
    };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else {
        return false;
    };
    let Ok(el) = doc.create_element("a") else {
        let _ = web_sys::Url::revoke_object_url(&url);
        return false;
    };
    let Ok(anchor) = el.dyn_into::<web_sys::HtmlAnchorElement>() else {
        let _ = web_sys::Url::revoke_object_url(&url);
        return false;
    };
    anchor.set_href(&url);
    anchor.set_download(filename);
    if let Some(body) = doc.body() {
        let _ = body.append_child(&anchor);
        anchor.click();
        let _ = body.remove_child(&anchor);
    } else {
        anchor.click();
    }
    wasm_bindgen_futures::spawn_local(async move {
        gloo_timers::future::TimeoutFuture::new(1000).await;
        let _ = web_sys::Url::revoke_object_url(&url);
    });
    true
}

/// Owned handle to a live `web_sys::EventSource` SSE connection.
/// Closes the stream and releases JS closures on drop.
pub struct StudioEventStream {
    es: EventSource,
    _handlers: Vec<(String, Closure<dyn FnMut(MessageEvent)>)>,
    _error_handler: Closure<dyn FnMut(web_sys::Event)>,
}

impl StudioEventStream {
    /// Connects to `/api/books/{id}/audiobook/jobs/{job_id}/events` and forwards every named
    /// studio phase event as well as unnamed `message` events to `on_event`.
    pub fn open<F, E>(
        client: &ApiClient,
        book_id: i64,
        job_id: &str,
        on_event: F,
        on_error: E,
    ) -> Result<Self, String>
    where
        F: Fn(StudioEventDto) + 'static,
        E: Fn(String) + 'static,
    {
        let url = client.url(&format!(
            "/api/books/{book_id}/audiobook/jobs/{}/events",
            urlencoding::encode(job_id)
        ));
        let init = EventSourceInit::new();
        init.set_with_credentials(true);
        let es = EventSource::new_with_event_source_init_dict(&url, &init)
            .map_err(|e| format!("Failed opening EventSource: {e:?}"))?;

        let on_event = std::rc::Rc::new(on_event);
        let phase_names = [
            "message",
            "preparing",
            "direction",
            "synthesis",
            "synthesizing",
            "verification",
            "mastering",
            "revising",
            "revised",
            "revision",
            "completed",
            "complete",
            "failed",
        ];

        let mut handlers = Vec::with_capacity(phase_names.len());
        for phase in phase_names {
            let cb_ref = on_event.clone();
            let closure = Closure::wrap(Box::new(move |ev: MessageEvent| {
                if let Some(raw) = ev.data().as_string()
                    && let Ok(parsed) = serde_json::from_str::<StudioEventDto>(&raw)
                {
                    cb_ref(parsed);
                }
            }) as Box<dyn FnMut(MessageEvent)>);
            let _ = es.add_event_listener_with_callback(phase, closure.as_ref().unchecked_ref());
            handlers.push((phase.to_string(), closure));
        }

        let err_closure = Closure::wrap(Box::new(move |_ev: web_sys::Event| {
            on_error("SSE stream interrupted (will retry automatically)".to_string());
        }) as Box<dyn FnMut(web_sys::Event)>);
        es.set_onerror(Some(err_closure.as_ref().unchecked_ref()));

        Ok(Self {
            es,
            _handlers: handlers,
            _error_handler: err_closure,
        })
    }

    pub fn close(&self) {
        self.es.close();
    }
}

impl Drop for StudioEventStream {
    fn drop(&mut self) {
        self.es.close();
    }
}
