//! Jellyfin & Emby connectors with exact `.NET ticks <-> ms` conversions.

use std::collections::BTreeMap;

use async_trait::async_trait;
use reqwest::Client;
use serde::Deserialize;
use serde_json::json;

use super::{
    MediaServerConfig, MediaServerConnector, MediaServerError, MediaServerKind,
    ProgressPushRequest, RemoteLibrary, RemoteMediaItem, RemoteMediaKind, ServerProbeResult,
    build_http_client, compute_progress_pct, ensure_success, normalize_base_url,
    parse_timestamp_ms, percent_encode_segment,
};

/// Exact number of `.NET` 100-nanosecond ticks in one millisecond.
pub const TICKS_PER_MS: u64 = 10_000;

/// Convert milliseconds to `.NET` ticks (`1 ms = 10_000 ticks`).
pub const fn ms_to_ticks(ms: u64) -> u64 {
    ms.saturating_mul(TICKS_PER_MS)
}

/// Convert `.NET` ticks to milliseconds (integer division by `10_000`).
pub const fn ticks_to_ms(ticks: u64) -> u64 {
    ticks / TICKS_PER_MS
}

#[derive(Debug, Clone)]
struct MediaBrowserClient {
    kind: MediaServerKind,
    base_url: String,
    token: String,
    user_id: Option<String>,
    client: Client,
}

impl MediaBrowserClient {
    fn new(kind: MediaServerKind, config: &MediaServerConfig) -> Self {
        Self {
            kind,
            base_url: normalize_base_url(&config.base_url),
            token: config.api_token.clone(),
            user_id: config.user_id.clone().filter(|u| !u.trim().is_empty()),
            client: build_http_client(),
        }
    }

    fn apply_auth(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self.kind {
            MediaServerKind::Jellyfin => builder.header(
                "Authorization",
                format!(
                    "MediaBrowser Client=\"calibre-rs\", Device=\"calibre-rs\", DeviceId=\"calibre-rs-sync\", Version=\"0.1.0\", Token=\"{}\"",
                    self.token
                ),
            ),
            MediaServerKind::Emby => builder.header("X-Emby-Token", &self.token),
            _ => builder.header("X-Emby-Token", &self.token),
        }
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.apply_auth(self.client.get(format!("{}{}", self.base_url, path)))
    }

    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.apply_auth(self.client.post(format!("{}{}", self.base_url, path)))
    }

    async fn resolve_user_id(&self) -> Result<String, MediaServerError> {
        if let Some(ref uid) = self.user_id {
            return Ok(uid.clone());
        }
        let resp = ensure_success(self.get("/Users").send().await?).await?;
        let users: Vec<MbUser> = resp.json().await?;
        users
            .into_iter()
            .next()
            .map(|u| u.id)
            .ok_or_else(|| MediaServerError::Config("no user_id configured and /Users returned empty".into()))
    }

    async fn probe(&self) -> Result<ServerProbeResult, MediaServerError> {
        let resp = ensure_success(self.get("/System/Info").send().await?).await?;
        let info: MbSystemInfo = resp.json().await?;
        let library_count = self.list_libraries().await.map(|l| l.len()).unwrap_or(0);
        let server_name = info
            .server_name
            .unwrap_or_else(|| self.kind.display_name().to_string());
        let version = info.version.unwrap_or_default();
        Ok(ServerProbeResult {
            ok: true,
            server_name: server_name.clone(),
            version,
            library_count,
            message: format!("Connected to {server_name} ({library_count} libraries)"),
        })
    }

    async fn list_libraries(&self) -> Result<Vec<RemoteLibrary>, MediaServerError> {
        let uid = self.resolve_user_id().await?;
        let path = format!("/Users/{}/Views", percent_encode_segment(&uid));
        let resp = ensure_success(self.get(&path).send().await?).await?;
        let views: MbViewsResponse = resp.json().await?;
        Ok(views
            .items
            .into_iter()
            .map(|v| {
                let kind = classify_collection_type(v.collection_type.as_deref(), &v.name);
                RemoteLibrary {
                    id: v.id,
                    name: v.name,
                    kind,
                }
            })
            .collect())
    }

    async fn list_items(&self, library_id: &str) -> Result<Vec<RemoteMediaItem>, MediaServerError> {
        let uid = self.resolve_user_id().await?;
        let path = format!("/Users/{}/Items", percent_encode_segment(&uid));
        let resp = ensure_success(
            self.get(&path)
                .query(&[
                    ("IncludeItemTypes", "AudioBook,Book"),
                    ("Recursive", "true"),
                    ("ParentId", library_id),
                    (
                        "Fields",
                        "Overview,ProviderIds,People,UserData,DateCreated,DateLastMediaAdded",
                    ),
                ])
                .send()
                .await?,
        )
        .await?;
        let page: MbItemsPage = resp.json().await?;
        Ok(page
            .items
            .into_iter()
            .map(|item| self.convert_item(library_id, item))
            .collect())
    }

    fn convert_item(&self, library_id: &str, item: MbItem) -> RemoteMediaItem {
        let mut authors = Vec::new();
        if !item.artists.is_empty() {
            authors.extend(item.artists);
        } else if !item.album_artists.is_empty() {
            authors.extend(item.album_artists.into_iter().map(|a| a.name));
        } else {
            for p in item.people {
                let role = p.person_type.as_deref().unwrap_or("");
                if matches!(role, "Author" | "Writer" | "Artist" | "") {
                    authors.push(p.name);
                }
            }
        }

        let isbn = item
            .provider_ids
            .get("Isbn")
            .or_else(|| item.provider_ids.get("ISBN"))
            .or_else(|| item.provider_ids.get("isbn"))
            .cloned()
            .filter(|s| !s.trim().is_empty());

        let kind = match item.item_type.as_deref().unwrap_or("") {
            "AudioBook" | "Audio" => RemoteMediaKind::Audiobook,
            "Comic" => RemoteMediaKind::Comic,
            _ => RemoteMediaKind::Ebook,
        };

        let duration_ms = item.run_time_ticks.map(ticks_to_ms);
        let user_data = item.user_data.unwrap_or_default();
        let position_ms = user_data
            .playback_position_ticks
            .map(ticks_to_ms)
            .unwrap_or(0);
        let is_finished = user_data.played.unwrap_or(false);
        let progress_pct =
            compute_progress_pct(position_ms, duration_ms, None, None, is_finished);

        let updated_at_ms = user_data
            .last_played_date
            .as_deref()
            .and_then(parse_timestamp_ms)
            .or_else(|| {
                item.date_last_media_added
                    .as_deref()
                    .and_then(parse_timestamp_ms)
            })
            .or_else(|| item.date_created.as_deref().and_then(parse_timestamp_ms))
            .unwrap_or(0);

        let cover_url = Some(format!(
            "{}/Items/{}/Images/Primary",
            self.base_url,
            percent_encode_segment(&item.id)
        ));
        let stream_url = if kind == RemoteMediaKind::Audiobook {
            Some(format!(
                "{}/Audio/{}/universal?api_key={}",
                self.base_url,
                percent_encode_segment(&item.id),
                self.token
            ))
        } else {
            None
        };

        RemoteMediaItem {
            remote_id: item.id,
            library_id: library_id.to_string(),
            title: item.name,
            authors,
            series: item.series_name,
            isbn,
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
    }

    async fn push_progress(&self, req: &ProgressPushRequest) -> Result<(), MediaServerError> {
        let pos_ticks = ms_to_ticks(req.position_ms);
        let progress_payload = json!({
            "ItemId": req.remote_id,
            "PositionTicks": pos_ticks,
            "IsPaused": true,
            "EventName": "pause",
        });
        ensure_success(
            self.post("/Sessions/Playing/Progress")
                .json(&progress_payload)
                .send()
                .await?,
        )
        .await?;

        if req.is_finished {
            let stopped_ticks = req
                .duration_ms
                .map(ms_to_ticks)
                .unwrap_or(pos_ticks)
                .max(pos_ticks);
            let stopped_payload = json!({
                "ItemId": req.remote_id,
                "PositionTicks": stopped_ticks,
            });
            ensure_success(
                self.post("/Sessions/Playing/Stopped")
                    .json(&stopped_payload)
                    .send()
                    .await?,
            )
            .await?;
        }
        Ok(())
    }
}

fn classify_collection_type(collection_type: Option<&str>, name: &str) -> RemoteMediaKind {
    let ct = collection_type.unwrap_or("").to_ascii_lowercase();
    let lower_name = name.to_ascii_lowercase();
    if ct.contains("audiobook") || ct == "music" || lower_name.contains("audiobook") {
        RemoteMediaKind::Audiobook
    } else if ct.contains("comic") || lower_name.contains("comic") || lower_name.contains("manga") {
        RemoteMediaKind::Comic
    } else {
        RemoteMediaKind::Ebook
    }
}

#[derive(Debug, Deserialize)]
struct MbUser {
    #[serde(rename = "Id")]
    id: String,
}

#[derive(Debug, Deserialize)]
struct MbSystemInfo {
    #[serde(default, rename = "ServerName")]
    server_name: Option<String>,
    #[serde(default, rename = "Version")]
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MbViewsResponse {
    #[serde(default, rename = "Items")]
    items: Vec<MbView>,
}

#[derive(Debug, Deserialize)]
struct MbItemsPage {
    #[serde(default, rename = "Items")]
    items: Vec<MbItem>,
}

#[derive(Debug, Deserialize)]
struct MbView {
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Name")]
    name: String,
    #[serde(default, rename = "CollectionType")]
    collection_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MbNameRef {
    #[serde(rename = "Name")]
    name: String,
}

#[derive(Debug, Deserialize)]
struct MbPerson {
    #[serde(rename = "Name")]
    name: String,
    #[serde(default, rename = "Type")]
    person_type: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct MbUserData {
    #[serde(default, rename = "PlaybackPositionTicks")]
    playback_position_ticks: Option<u64>,
    #[serde(default, rename = "Played")]
    played: Option<bool>,
    #[serde(default, rename = "LastPlayedDate")]
    last_played_date: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MbItem {
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Name")]
    name: String,
    #[serde(default, rename = "Type")]
    item_type: Option<String>,
    #[serde(default, rename = "Artists")]
    artists: Vec<String>,
    #[serde(default, rename = "AlbumArtists")]
    album_artists: Vec<MbNameRef>,
    #[serde(default, rename = "People")]
    people: Vec<MbPerson>,
    #[serde(default, rename = "SeriesName")]
    series_name: Option<String>,
    #[serde(default, rename = "ProviderIds")]
    provider_ids: BTreeMap<String, String>,
    #[serde(default, rename = "RunTimeTicks")]
    run_time_ticks: Option<u64>,
    #[serde(default, rename = "UserData")]
    user_data: Option<MbUserData>,
    #[serde(default, rename = "DateCreated")]
    date_created: Option<String>,
    #[serde(default, rename = "DateLastMediaAdded")]
    date_last_media_added: Option<String>,
}

/// Connector for Jellyfin Media Server (`Authorization: MediaBrowser Token="..."`).
#[derive(Debug, Clone)]
pub struct JellyfinConnector {
    inner: MediaBrowserClient,
}

impl JellyfinConnector {
    pub fn new(config: &MediaServerConfig) -> Self {
        Self {
            inner: MediaBrowserClient::new(MediaServerKind::Jellyfin, config),
        }
    }
}

#[async_trait]
impl MediaServerConnector for JellyfinConnector {
    fn kind(&self) -> MediaServerKind {
        MediaServerKind::Jellyfin
    }

    async fn probe(&self) -> Result<ServerProbeResult, MediaServerError> {
        self.inner.probe().await
    }

    async fn list_libraries(&self) -> Result<Vec<RemoteLibrary>, MediaServerError> {
        self.inner.list_libraries().await
    }

    async fn list_items(&self, library_id: &str) -> Result<Vec<RemoteMediaItem>, MediaServerError> {
        self.inner.list_items(library_id).await
    }

    async fn push_progress(&self, req: &ProgressPushRequest) -> Result<(), MediaServerError> {
        self.inner.push_progress(req).await
    }
}

/// Connector for Emby Server (`X-Emby-Token`).
#[derive(Debug, Clone)]
pub struct EmbyConnector {
    inner: MediaBrowserClient,
}

impl EmbyConnector {
    pub fn new(config: &MediaServerConfig) -> Self {
        Self {
            inner: MediaBrowserClient::new(MediaServerKind::Emby, config),
        }
    }
}

#[async_trait]
impl MediaServerConnector for EmbyConnector {
    fn kind(&self) -> MediaServerKind {
        MediaServerKind::Emby
    }

    async fn probe(&self) -> Result<ServerProbeResult, MediaServerError> {
        self.inner.probe().await
    }

    async fn list_libraries(&self) -> Result<Vec<RemoteLibrary>, MediaServerError> {
        self.inner.list_libraries().await
    }

    async fn list_items(&self, library_id: &str) -> Result<Vec<RemoteMediaItem>, MediaServerError> {
        self.inner.list_items(library_id).await
    }

    async fn push_progress(&self, req: &ProgressPushRequest) -> Result<(), MediaServerError> {
        self.inner.push_progress(req).await
    }
}
