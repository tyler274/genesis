//! Plex Media Server connector (`X-Plex-Token` + `Accept: application/json`).

use async_trait::async_trait;
use reqwest::Client;
use serde::Deserialize;

use super::{
    MediaServerConfig, MediaServerConnector, MediaServerError, MediaServerKind,
    ProgressPushRequest, RemoteLibrary, RemoteMediaItem, RemoteMediaKind, ServerProbeResult,
    build_http_client, compute_progress_pct, ensure_success, normalize_base_url,
    percent_encode_segment,
};

/// Connector for Plex Media Server libraries (audiobooks, ebooks, comics).
#[derive(Debug, Clone)]
pub struct PlexConnector {
    base_url: String,
    token: String,
    client: Client,
}

impl PlexConnector {
    pub fn new(config: &MediaServerConfig) -> Self {
        Self {
            base_url: normalize_base_url(&config.base_url),
            token: config.api_token.clone(),
            client: build_http_client(),
        }
    }

    fn authed_get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{}", self.base_url, path))
            .header("X-Plex-Token", &self.token)
            .header("Accept", "application/json")
    }
}

#[derive(Debug, Deserialize)]
struct PlexEnvelope<T> {
    #[serde(rename = "MediaContainer")]
    container: T,
}

#[derive(Debug, Deserialize)]
struct PlexIdentityContainer {
    #[serde(default, rename = "friendlyName")]
    friendly_name: Option<String>,
    #[serde(default, rename = "machineIdentifier")]
    machine_identifier: Option<String>,
    #[serde(default)]
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PlexSectionsContainer {
    #[serde(default, rename = "Directory")]
    directories: Vec<PlexSection>,
}

#[derive(Debug, Deserialize)]
struct PlexSection {
    key: String,
    title: String,
    #[serde(default, rename = "type")]
    section_type: String,
}

#[derive(Debug, Deserialize)]
struct PlexMetadataContainer {
    #[serde(default, rename = "Metadata")]
    metadata: Vec<PlexMetadata>,
}

#[derive(Debug, Deserialize)]
struct PlexTag {
    tag: String,
}

#[derive(Debug, Deserialize)]
struct PlexGuid {
    id: String,
}

#[derive(Debug, Deserialize)]
struct PlexPart {
    #[serde(default)]
    key: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PlexMedia {
    #[serde(default, rename = "Part")]
    parts: Vec<PlexPart>,
}

#[derive(Debug, Deserialize)]
struct PlexMetadata {
    #[serde(rename = "ratingKey")]
    rating_key: String,
    title: String,
    #[serde(default, rename = "type")]
    item_type: Option<String>,
    #[serde(default, rename = "grandparentTitle")]
    grandparent_title: Option<String>,
    #[serde(default, rename = "parentTitle")]
    parent_title: Option<String>,
    #[serde(default, rename = "Author")]
    authors: Vec<PlexTag>,
    #[serde(default, rename = "Writer")]
    writers: Vec<PlexTag>,
    #[serde(default, rename = "Guid")]
    guids: Vec<PlexGuid>,
    #[serde(default)]
    duration: Option<u64>,
    #[serde(default, rename = "viewOffset")]
    view_offset: Option<u64>,
    #[serde(default, rename = "viewCount")]
    view_count: Option<u64>,
    #[serde(default, rename = "updatedAt")]
    updated_at: Option<i64>,
    #[serde(default, rename = "lastViewedAt")]
    last_viewed_at: Option<i64>,
    #[serde(default)]
    thumb: Option<String>,
    #[serde(default, rename = "Media")]
    media: Vec<PlexMedia>,
}

fn classify_plex_kind(section_type: &str, title: &str) -> RemoteMediaKind {
    let t = section_type.to_ascii_lowercase();
    let name = title.to_ascii_lowercase();
    if name.contains("comic") || name.contains("manga") || t.contains("comic") {
        RemoteMediaKind::Comic
    } else if t == "artist" || t == "audio" || t == "audiobook" || name.contains("audiobook") {
        RemoteMediaKind::Audiobook
    } else if t == "photo" {
        RemoteMediaKind::Comic
    } else {
        RemoteMediaKind::Ebook
    }
}

fn extract_plex_isbn(guids: &[PlexGuid]) -> Option<String> {
    for g in guids {
        let lower = g.id.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("isbn://") {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

#[async_trait]
impl MediaServerConnector for PlexConnector {
    fn kind(&self) -> MediaServerKind {
        MediaServerKind::Plex
    }

    async fn probe(&self) -> Result<ServerProbeResult, MediaServerError> {
        let resp = ensure_success(self.authed_get("/identity").send().await?).await?;
        let env: PlexEnvelope<PlexIdentityContainer> = resp.json().await?;
        let library_count = self.list_libraries().await.map(|libs| libs.len()).unwrap_or(0);
        let server_name = env
            .container
            .friendly_name
            .or(env.container.machine_identifier)
            .unwrap_or_else(|| "Plex".to_string());
        let version = env.container.version.unwrap_or_default();
        Ok(ServerProbeResult {
            ok: true,
            server_name,
            version,
            library_count,
            message: format!("Connected to Plex ({library_count} libraries)"),
        })
    }

    async fn list_libraries(&self) -> Result<Vec<RemoteLibrary>, MediaServerError> {
        let resp = ensure_success(self.authed_get("/library/sections").send().await?).await?;
        let env: PlexEnvelope<PlexSectionsContainer> = resp.json().await?;
        Ok(env
            .container
            .directories
            .into_iter()
            .map(|d| {
                let kind = classify_plex_kind(&d.section_type, &d.title);
                RemoteLibrary {
                    id: d.key,
                    name: d.title,
                    kind,
                }
            })
            .collect())
    }

    async fn list_items(&self, library_id: &str) -> Result<Vec<RemoteMediaItem>, MediaServerError> {
        let path = format!(
            "/library/sections/{}/all",
            percent_encode_segment(library_id)
        );
        let resp = ensure_success(self.authed_get(&path).send().await?).await?;
        let env: PlexEnvelope<PlexMetadataContainer> = resp.json().await?;
        let items = env
            .container
            .metadata
            .into_iter()
            .map(|m| {
                let mut authors: Vec<String> = m.authors.into_iter().map(|t| t.tag).collect();
                if authors.is_empty() {
                    authors = m.writers.into_iter().map(|t| t.tag).collect();
                }
                if authors.is_empty()
                    && let Some(gp) = m.grandparent_title.as_deref()
                    && !gp.trim().is_empty()
                {
                    authors.push(gp.trim().to_string());
                }

                let kind = match m.item_type.as_deref().unwrap_or("") {
                    "track" | "album" | "audiobook" => RemoteMediaKind::Audiobook,
                    "comic" => RemoteMediaKind::Comic,
                    _ => {
                        if m.duration.unwrap_or(0) > 0 {
                            RemoteMediaKind::Audiobook
                        } else {
                            RemoteMediaKind::Ebook
                        }
                    }
                };

                let position_ms = m.view_offset.unwrap_or(0);
                let duration_ms = m.duration;
                let view_count = m.view_count.unwrap_or(0);
                let raw_pct = compute_progress_pct(position_ms, duration_ms, None, None, false);
                let is_finished = view_count > 0 || raw_pct >= 99.5;
                let progress_pct =
                    compute_progress_pct(position_ms, duration_ms, None, None, is_finished);

                let ts_sec = m
                    .last_viewed_at
                    .unwrap_or(0)
                    .max(m.updated_at.unwrap_or(0));
                let updated_at_ms = ts_sec.saturating_mul(1000);

                let cover_url = m
                    .thumb
                    .map(|t| format!("{}{}?X-Plex-Token={}", self.base_url, t, self.token));
                let stream_url = m
                    .media
                    .first()
                    .and_then(|med| med.parts.first())
                    .and_then(|p| p.key.as_deref())
                    .map(|k| format!("{}{}?X-Plex-Token={}", self.base_url, k, self.token));

                RemoteMediaItem {
                    remote_id: m.rating_key,
                    library_id: library_id.to_string(),
                    title: m.title,
                    authors,
                    series: m.parent_title,
                    isbn: extract_plex_isbn(&m.guids),
                    kind,
                    duration_ms,
                    position_ms,
                    page_num: None,
                    total_pages: None,
                    progress_pct,
                    is_finished,
                    updated_at_ms,
                    cover_url,
                    stream_url,
                }
            })
            .collect();
        Ok(items)
    }

    async fn push_progress(&self, req: &ProgressPushRequest) -> Result<(), MediaServerError> {
        let state = if req.is_finished { "stopped" } else { "paused" };
        let view_count = if req.is_finished { "1" } else { "0" };
        let duration = req.duration_ms.unwrap_or(0);
        let key = format!("/library/metadata/{}", req.remote_id);

        let resp = self
            .authed_get("/:/timeline")
            .query(&[
                ("ratingKey", req.remote_id.as_str()),
                ("key", key.as_str()),
                ("state", state),
                ("time", &req.position_ms.to_string()),
                ("duration", &duration.to_string()),
                ("viewCount", view_count),
            ])
            .send()
            .await?;
        ensure_success(resp).await?;
        Ok(())
    }
}
