//! Audiobookshelf connector (`Authorization: Bearer <token>`).

use async_trait::async_trait;
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde_json::json;

use super::{
    MediaServerConfig, MediaServerConnector, MediaServerError, MediaServerKind,
    ProgressPushRequest, RemoteLibrary, RemoteMediaItem, RemoteMediaKind, ServerProbeResult,
    build_http_client, compute_progress_pct, ensure_success, normalize_base_url,
    percent_encode_segment,
};

/// Connector for Audiobookshelf servers.
#[derive(Debug, Clone)]
pub struct AudiobookshelfConnector {
    base_url: String,
    token: String,
    client: Client,
}

impl AudiobookshelfConnector {
    pub fn new(config: &MediaServerConfig) -> Self {
        Self {
            base_url: normalize_base_url(&config.base_url),
            token: config.api_token.clone(),
            client: build_http_client(),
        }
    }

    fn bearer_get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{}", self.base_url, path))
            .bearer_auth(&self.token)
    }

    fn bearer_patch(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .patch(format!("{}{}", self.base_url, path))
            .bearer_auth(&self.token)
    }

    async fn fetch_progress(&self, item_id: &str) -> Result<Option<AbsProgress>, MediaServerError> {
        let path = format!("/api/me/progress/{}", percent_encode_segment(item_id));
        let resp = self.bearer_get(&path).send().await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let resp = ensure_success(resp).await?;
        let text = resp.text().await?;
        if text.trim().is_empty() || text.trim() == "null" {
            return Ok(None);
        }
        let prog: AbsProgress = serde_json::from_str(&text)?;
        Ok(Some(prog))
    }
}

#[derive(Debug, Deserialize)]
struct AbsLibrariesResp {
    #[serde(default)]
    libraries: Vec<AbsLibrary>,
}

#[derive(Debug, Deserialize)]
struct AbsLibrary {
    id: String,
    name: String,
    #[serde(default, rename = "mediaType")]
    media_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AbsItemsResp {
    #[serde(default)]
    results: Vec<AbsItem>,
}

#[derive(Debug, Deserialize)]
struct AbsItem {
    id: String,
    #[serde(default)]
    media: AbsMedia,
    #[serde(default, rename = "userMediaProgress")]
    user_media_progress: Option<AbsProgress>,
    #[serde(default, rename = "updatedAt")]
    updated_at: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
struct AbsMedia {
    #[serde(default)]
    metadata: AbsMetadata,
    #[serde(default)]
    duration: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
struct AbsMetadata {
    #[serde(default)]
    title: String,
    #[serde(default, rename = "authorName")]
    author_name: Option<String>,
    #[serde(default)]
    authors: Vec<AbsNamed>,
    #[serde(default, rename = "seriesName")]
    series_name: Option<String>,
    #[serde(default)]
    series: Vec<AbsNamed>,
    #[serde(default)]
    isbn: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AbsNamed {
    name: String,
}

#[derive(Debug, Clone, Deserialize)]
struct AbsProgress {
    #[serde(default, rename = "currentTime")]
    current_time: Option<f64>,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    progress: Option<f64>,
    #[serde(default, rename = "isFinished")]
    is_finished: Option<bool>,
    #[serde(default, rename = "lastUpdate")]
    last_update: Option<i64>,
}

#[async_trait]
impl MediaServerConnector for AudiobookshelfConnector {
    fn kind(&self) -> MediaServerKind {
        MediaServerKind::Audiobookshelf
    }

    async fn probe(&self) -> Result<ServerProbeResult, MediaServerError> {
        let libs = self.list_libraries().await?;
        let library_count = libs.len();
        Ok(ServerProbeResult {
            ok: true,
            server_name: "Audiobookshelf".to_string(),
            version: String::new(),
            library_count,
            message: format!("Connected to Audiobookshelf ({library_count} libraries)"),
        })
    }

    async fn list_libraries(&self) -> Result<Vec<RemoteLibrary>, MediaServerError> {
        let resp = ensure_success(self.bearer_get("/api/libraries").send().await?).await?;
        let body: AbsLibrariesResp = resp.json().await?;
        Ok(body
            .libraries
            .into_iter()
            .map(|l| {
                let kind = match l.media_type.as_deref().unwrap_or("book") {
                    "podcast" | "audiobook" | "book" => RemoteMediaKind::Audiobook,
                    _ => RemoteMediaKind::Ebook,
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
        let path = format!(
            "/api/libraries/{}/items",
            percent_encode_segment(library_id)
        );
        let resp = ensure_success(self.bearer_get(&path).send().await?).await?;
        let body: AbsItemsResp = resp.json().await?;

        let mut items = Vec::with_capacity(body.results.len());
        for raw in body.results {
            let progress = match self.fetch_progress(&raw.id).await? {
                Some(p) => Some(p),
                None => raw.user_media_progress,
            };

            let mut authors: Vec<String> = raw
                .media
                .metadata
                .authors
                .into_iter()
                .map(|a| a.name)
                .collect();
            if authors.is_empty()
                && let Some(name) = raw.media.metadata.author_name.as_deref()
                && !name.trim().is_empty()
            {
                authors.extend(
                    name.split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                );
            }

            let series = raw
                .media
                .metadata
                .series
                .into_iter()
                .next()
                .map(|s| s.name)
                .or(raw.media.metadata.series_name)
                .filter(|s| !s.trim().is_empty());

            let duration_sec = progress
                .as_ref()
                .and_then(|p| p.duration)
                .or(raw.media.duration);
            let duration_ms = duration_sec.map(|s| (s.max(0.0) * 1000.0).round() as u64);

            let position_ms = progress
                .as_ref()
                .and_then(|p| p.current_time)
                .map(|s| (s.max(0.0) * 1000.0).round() as u64)
                .unwrap_or(0);

            let is_finished = progress
                .as_ref()
                .and_then(|p| p.is_finished)
                .unwrap_or(false);

            let progress_pct = if let Some(frac) = progress.as_ref().and_then(|p| p.progress) {
                (frac * 100.0).clamp(0.0, 100.0) as f32
            } else {
                compute_progress_pct(position_ms, duration_ms, None, None, is_finished)
            };

            let updated_at_ms = progress
                .as_ref()
                .and_then(|p| p.last_update)
                .or(raw.updated_at)
                .unwrap_or(0);

            let cover_url = Some(format!(
                "{}/api/items/{}/cover",
                self.base_url,
                percent_encode_segment(&raw.id)
            ));
            let stream_url = Some(format!(
                "{}/api/items/{}/play",
                self.base_url,
                percent_encode_segment(&raw.id)
            ));

            items.push(RemoteMediaItem {
                remote_id: raw.id,
                library_id: library_id.to_string(),
                title: raw.media.metadata.title,
                authors,
                series,
                isbn: raw.media.metadata.isbn.filter(|s| !s.trim().is_empty()),
                kind: RemoteMediaKind::Audiobook,
                duration_ms,
                position_ms,
                page_num: None,
                total_pages: None,
                progress_pct,
                is_finished,
                updated_at_ms,
                cover_url,
                stream_url,
            });
        }
        Ok(items)
    }

    async fn push_progress(&self, req: &ProgressPushRequest) -> Result<(), MediaServerError> {
        let current_time = req.position_ms as f64 / 1000.0;
        let duration_sec = req.duration_ms.map(|d| d as f64 / 1000.0);
        let progress_fraction = if req.is_finished {
            1.0
        } else if let Some(dur_ms) = req.duration_ms
            && dur_ms > 0
        {
            (req.position_ms as f64 / dur_ms as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let mut payload = json!({
            "currentTime": current_time,
            "progress": progress_fraction,
            "isFinished": req.is_finished,
        });
        if let Some(dur) = duration_sec {
            payload["duration"] = json!(dur);
        }

        let path = format!(
            "/api/me/progress/{}",
            percent_encode_segment(&req.remote_id)
        );
        ensure_success(self.bearer_patch(&path).json(&payload).send().await?).await?;
        Ok(())
    }
}
