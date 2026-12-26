//! Kavita (`x-api-key`) and Komga (`X-API-Key`) ebook/comic/manga connectors.

use async_trait::async_trait;
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde_json::json;

use super::{
    MediaServerConfig, MediaServerConnector, MediaServerError, MediaServerKind,
    ProgressPushRequest, RemoteLibrary, RemoteMediaItem, RemoteMediaKind, ServerProbeResult,
    build_http_client, compute_progress_pct, ensure_success, normalize_base_url,
    parse_timestamp_ms, percent_encode_segment,
};

// ---------------------------------------------------------------------------
// Kavita
// ---------------------------------------------------------------------------

/// Connector for Kavita ebook/manga/comic servers (`x-api-key`).
#[derive(Debug, Clone)]
pub struct KavitaConnector {
    base_url: String,
    api_key: String,
    client: Client,
}

impl KavitaConnector {
    pub fn new(config: &MediaServerConfig) -> Self {
        Self {
            base_url: normalize_base_url(&config.base_url),
            api_key: config.api_token.clone(),
            client: build_http_client(),
        }
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{}", self.base_url, path))
            .header("x-api-key", &self.api_key)
    }

    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}{}", self.base_url, path))
            .header("x-api-key", &self.api_key)
    }
}

#[derive(Debug, Deserialize)]
struct KavitaLibrary {
    id: i64,
    name: String,
    #[serde(default, rename = "type")]
    lib_type: i32,
}

#[derive(Debug, Deserialize)]
struct KavitaSeries {
    id: i64,
    name: String,
    #[serde(default, rename = "libraryId")]
    library_id: i64,
    #[serde(default, rename = "chapterId")]
    chapter_id: Option<i64>,
    #[serde(default, rename = "volumeId")]
    volume_id: Option<i64>,
    #[serde(default, rename = "pagesRead")]
    pages_read: Option<u32>,
    #[serde(default)]
    pages: Option<u32>,
    #[serde(default, rename = "latestReadDate")]
    latest_read_date: Option<String>,
    #[serde(default, rename = "lastModifiedUtc")]
    last_modified_utc: Option<String>,
    #[serde(default)]
    isbn: Option<String>,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    format: Option<i32>,
}

fn kavita_kind(lib_type: i32) -> RemoteMediaKind {
    match lib_type {
        // 2 = Book, 4 = LightNovel in Kavita's LibraryType enum
        2 | 4 => RemoteMediaKind::Ebook,
        _ => RemoteMediaKind::Comic,
    }
}

#[async_trait]
impl MediaServerConnector for KavitaConnector {
    fn kind(&self) -> MediaServerKind {
        MediaServerKind::Kavita
    }

    async fn probe(&self) -> Result<ServerProbeResult, MediaServerError> {
        let libs = self.list_libraries().await?;
        let library_count = libs.len();
        Ok(ServerProbeResult {
            ok: true,
            server_name: "Kavita".to_string(),
            version: String::new(),
            library_count,
            message: format!("Connected to Kavita ({library_count} libraries)"),
        })
    }

    async fn list_libraries(&self) -> Result<Vec<RemoteLibrary>, MediaServerError> {
        let resp = ensure_success(self.get("/api/Library/libraries").send().await?).await?;
        let libs: Vec<KavitaLibrary> = resp.json().await?;
        Ok(libs
            .into_iter()
            .map(|l| RemoteLibrary {
                id: l.id.to_string(),
                name: l.name,
                kind: kavita_kind(l.lib_type),
            })
            .collect())
    }

    async fn list_items(&self, library_id: &str) -> Result<Vec<RemoteMediaItem>, MediaServerError> {
        // Real Kavita uses POST /api/Series/all-v2 with an empty filter body;
        // if a server responds 405 Method Not Allowed, fall back to GET.
        let resp = self.post("/api/Series/all-v2").json(&json!({})).send().await?;
        let resp = if resp.status() == StatusCode::METHOD_NOT_ALLOWED {
            self.get("/api/Series/all-v2").send().await?
        } else {
            resp
        };
        let resp = ensure_success(resp).await?;
        let series_list: Vec<KavitaSeries> = resp.json().await?;

        let filter_id = library_id.parse::<i64>().ok();
        let items = series_list
            .into_iter()
            .filter(|s| {
                library_id.is_empty()
                    || library_id.eq_ignore_ascii_case("all")
                    || filter_id.is_none_or(|fid| s.library_id == fid)
            })
            .map(|s| {
                let page_num = s.pages_read;
                let total_pages = s.pages;
                let is_finished = match (page_num, total_pages) {
                    (Some(read), Some(total)) if total > 0 => read >= total,
                    _ => false,
                };
                let progress_pct =
                    compute_progress_pct(0, None, page_num, total_pages, is_finished);
                let updated_at_ms = s
                    .latest_read_date
                    .as_deref()
                    .and_then(parse_timestamp_ms)
                    .or_else(|| s.last_modified_utc.as_deref().and_then(parse_timestamp_ms))
                    .unwrap_or(0);
                let remote_id = match s.chapter_id {
                    Some(cid) => format!("{}:{}", s.id, cid),
                    None => s.id.to_string(),
                };
                let kind = match s.format {
                    Some(3) => RemoteMediaKind::Ebook, // EPUB in Kavita MangaFormat enum
                    _ => RemoteMediaKind::Comic,
                };
                let cover_url = Some(format!(
                    "{}/api/Image/series-cover?seriesId={}",
                    self.base_url, s.id
                ));
                let _ = s.volume_id;

                RemoteMediaItem {
                    remote_id,
                    library_id: s.library_id.to_string(),
                    title: s.name.clone(),
                    authors: s.authors,
                    series: Some(s.name),
                    isbn: s.isbn.filter(|x| !x.trim().is_empty()),
                    kind,
                    duration_ms: None,
                    position_ms: 0,
                    page_num,
                    total_pages,
                    progress_pct,
                    is_finished,
                    updated_at_ms,
                    cover_url,
                    stream_url: None,
                }
            })
            .collect();
        Ok(items)
    }

    async fn push_progress(&self, req: &ProgressPushRequest) -> Result<(), MediaServerError> {
        let (series_id, chapter_id) = match req.remote_id.split_once(':') {
            Some((s, c)) => (
                s.parse::<i64>().unwrap_or(0),
                c.parse::<i64>().unwrap_or(0),
            ),
            None => {
                let id = req.remote_id.parse::<i64>().unwrap_or(0);
                (id, id)
            }
        };
        let page_num = if req.is_finished {
            req.total_pages.or(req.page_num).unwrap_or(0)
        } else {
            req.page_num.unwrap_or(0)
        };
        let book_scroll_id = format!("page-{page_num}");

        let payload = json!({
            "volumeId": 0,
            "seriesId": series_id,
            "chapterId": chapter_id,
            "pageNum": page_num,
            "bookScrollId": book_scroll_id,
        });
        ensure_success(
            self.post("/api/Reader/progress")
                .json(&payload)
                .send()
                .await?,
        )
        .await?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Komga
// ---------------------------------------------------------------------------

/// Connector for Komga comic/manga/ebook servers (`X-API-Key`).
#[derive(Debug, Clone)]
pub struct KomgaConnector {
    base_url: String,
    api_key: String,
    client: Client,
}

impl KomgaConnector {
    pub fn new(config: &MediaServerConfig) -> Self {
        Self {
            base_url: normalize_base_url(&config.base_url),
            api_key: config.api_token.clone(),
            client: build_http_client(),
        }
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{}", self.base_url, path))
            .header("X-API-Key", &self.api_key)
    }

    fn patch(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .patch(format!("{}{}", self.base_url, path))
            .header("X-API-Key", &self.api_key)
    }
}

#[derive(Debug, Deserialize)]
struct KomgaLibrary {
    id: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct KomgaBooksPage {
    #[serde(default)]
    content: Vec<KomgaBook>,
}

#[derive(Debug, Deserialize)]
struct KomgaAuthor {
    name: String,
}

#[derive(Debug, Default, Deserialize)]
struct KomgaBookMetadata {
    #[serde(default)]
    title: String,
    #[serde(default)]
    authors: Vec<KomgaAuthor>,
    #[serde(default)]
    isbn: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct KomgaMedia {
    #[serde(default, rename = "pagesCount")]
    pages_count: Option<u32>,
    #[serde(default, rename = "mediaType")]
    media_type: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct KomgaReadProgress {
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    completed: bool,
    #[serde(default, rename = "lastModified")]
    last_modified: Option<String>,
}

#[derive(Debug, Deserialize)]
struct KomgaBook {
    id: String,
    #[serde(default, rename = "libraryId")]
    library_id: Option<String>,
    #[serde(default, rename = "seriesTitle")]
    series_title: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    metadata: KomgaBookMetadata,
    #[serde(default)]
    media: KomgaMedia,
    #[serde(default, rename = "readProgress")]
    read_progress: Option<KomgaReadProgress>,
    #[serde(default, rename = "lastModified")]
    last_modified: Option<String>,
}

#[async_trait]
impl MediaServerConnector for KomgaConnector {
    fn kind(&self) -> MediaServerKind {
        MediaServerKind::Komga
    }

    async fn probe(&self) -> Result<ServerProbeResult, MediaServerError> {
        let libs = self.list_libraries().await?;
        let library_count = libs.len();
        Ok(ServerProbeResult {
            ok: true,
            server_name: "Komga".to_string(),
            version: String::new(),
            library_count,
            message: format!("Connected to Komga ({library_count} libraries)"),
        })
    }

    async fn list_libraries(&self) -> Result<Vec<RemoteLibrary>, MediaServerError> {
        let resp = ensure_success(self.get("/api/v1/libraries").send().await?).await?;
        let libs: Vec<KomgaLibrary> = resp.json().await?;
        Ok(libs
            .into_iter()
            .map(|l| {
                let lower = l.name.to_ascii_lowercase();
                let kind = if lower.contains("book") || lower.contains("epub") || lower.contains("novel") {
                    RemoteMediaKind::Ebook
                } else {
                    RemoteMediaKind::Comic
                };
                RemoteLibrary {
                    id: l.id,
                    name: l.name,
                    kind,
                }
            })
            .collect())
    }

    async fn list_items(&self, library_id: &str) -> Result<Vec<RemoteMediaItem>, MediaServerError> {
        let resp = ensure_success(
            self.get("/api/v1/books")
                .query(&[("library_id", library_id), ("unpaged", "true")])
                .send()
                .await?,
        )
        .await?;
        let text = resp.text().await?;
        let books: Vec<KomgaBook> = if text.trim_start().starts_with('[') {
            serde_json::from_str(&text)?
        } else {
            let page: KomgaBooksPage = serde_json::from_str(&text)?;
            page.content
        };

        Ok(books
            .into_iter()
            .map(|b| {
                let title = if b.metadata.title.trim().is_empty() {
                    b.name
                } else {
                    b.metadata.title
                };
                let authors = b.metadata.authors.into_iter().map(|a| a.name).collect();
                let kind = if b
                    .media
                    .media_type
                    .as_deref()
                    .is_some_and(|mt| mt.contains("epub"))
                {
                    RemoteMediaKind::Ebook
                } else {
                    RemoteMediaKind::Comic
                };
                let total_pages = b.media.pages_count;
                let rp = b.read_progress.unwrap_or_default();
                let page_num = rp.page;
                let is_finished = rp.completed;
                let progress_pct =
                    compute_progress_pct(0, None, page_num, total_pages, is_finished);
                let updated_at_ms = rp
                    .last_modified
                    .as_deref()
                    .and_then(parse_timestamp_ms)
                    .or_else(|| b.last_modified.as_deref().and_then(parse_timestamp_ms))
                    .unwrap_or(0);
                let cover_url = Some(format!(
                    "{}/api/v1/books/{}/thumbnail",
                    self.base_url,
                    percent_encode_segment(&b.id)
                ));

                RemoteMediaItem {
                    remote_id: b.id,
                    library_id: b.library_id.unwrap_or_else(|| library_id.to_string()),
                    title,
                    authors,
                    series: b.series_title.filter(|s| !s.trim().is_empty()),
                    isbn: b.metadata.isbn.filter(|s| !s.trim().is_empty()),
                    kind,
                    duration_ms: None,
                    position_ms: 0,
                    page_num,
                    total_pages,
                    progress_pct,
                    is_finished,
                    updated_at_ms,
                    cover_url,
                    stream_url: None,
                }
            })
            .collect())
    }

    async fn push_progress(&self, req: &ProgressPushRequest) -> Result<(), MediaServerError> {
        let page = if req.is_finished {
            req.total_pages.or(req.page_num).unwrap_or(1).max(1)
        } else {
            req.page_num.unwrap_or(1).max(1)
        };
        let payload = json!({
            "page": page,
            "completed": req.is_finished,
        });
        let path = format!(
            "/api/v1/books/{}/read-progress",
            percent_encode_segment(&req.remote_id)
        );
        ensure_success(self.patch(&path).json(&payload).send().await?).await?;
        Ok(())
    }
}
