//! Mock-HTTP integration tests for all 6 home media server connectors,
//! exact `.NET ticks <-> ms` conversions, bidirectional `MediaSyncEngine`
//! (including Whispersync bridging + `PullOnly` / `PushOnly`), and NFO/ABS export.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use genesis_db::{Library, NewBook, library_uuid};
use genesis_devices::{
    MediaServerConfig, MediaServerKind, MediaSyncEngine, ProgressPushRequest, RemoteMediaKind,
    SyncDirection, build_connector, export_for_media_server, ms_to_ticks, ticks_to_ms,
};
use genesis_reader::{
    AnchorStore, BookKey, Edition, ReadAlongPassageKind, ReadingMark, Timeline, TimelinePassage,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;

async fn spawn_mock(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), handle)
}

#[test]
fn ticks_and_ms_exact_conversion() {
    assert_eq!(ms_to_ticks(0), 0);
    assert_eq!(ms_to_ticks(1), 10_000);
    assert_eq!(ms_to_ticks(12_345), 123_450_000);
    assert_eq!(ticks_to_ms(0), 0);
    assert_eq!(ticks_to_ms(10_000), 1);
    assert_eq!(ticks_to_ms(123_450_000), 12_345);
    assert_eq!(ticks_to_ms(ms_to_ticks(3_600_000)), 3_600_000);
    assert_eq!(ms_to_ticks(u64::MAX), u64::MAX);
}

#[test]
fn media_server_kind_metadata_and_serde() {
    assert_eq!(MediaServerKind::ALL.len(), 6);
    for kind in MediaServerKind::ALL {
        let json_str = serde_json::to_string(&kind).unwrap();
        let parsed: MediaServerKind = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed, kind);
        assert_eq!(kind.to_string().parse::<MediaServerKind>().unwrap(), kind);
        assert!(!kind.display_name().is_empty());
        assert!(kind.default_port() > 0);
    }
    assert_eq!(
        "abs".parse::<MediaServerKind>().unwrap(),
        MediaServerKind::Audiobookshelf
    );
    assert_eq!(SyncDirection::default(), SyncDirection::TwoWay);
}

#[tokio::test]
async fn plex_connector_mock_round_trip() {
    let pushed = Arc::new(Mutex::new(Vec::<HashMap<String, String>>::new()));
    let pushed_c = pushed.clone();

    let app = Router::new()
        .route(
            "/identity",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers.get("x-plex-token").unwrap(), "plex-tok");
                assert_eq!(headers.get("accept").unwrap(), "application/json");
                Json(json!({
                    "MediaContainer": {
                        "friendlyName": "HomePlex",
                        "version": "1.41.0"
                    }
                }))
            }),
        )
        .route(
            "/library/sections",
            get(|| async {
                Json(json!({
                    "MediaContainer": {
                        "Directory": [
                            { "key": "1", "title": "Audiobooks", "type": "artist" },
                            { "key": "2", "title": "Comics", "type": "photo" }
                        ]
                    }
                }))
            }),
        )
        .route(
            "/library/sections/{key}/all",
            get(|Path(key): Path<String>| async move {
                assert_eq!(key, "1");
                Json(json!({
                    "MediaContainer": {
                        "Metadata": [
                            {
                                "ratingKey": "9001",
                                "title": "Dune",
                                "type": "audiobook",
                                "grandparentTitle": "Frank Herbert",
                                "parentTitle": "Dune Chronicles",
                                "Guid": [{ "id": "isbn://9780441172719" }],
                                "duration": 600_000,
                                "viewOffset": 150_000,
                                "viewCount": 0,
                                "updatedAt": 1_700_000_000,
                                "thumb": "/library/metadata/9001/thumb",
                                "Media": [{ "Part": [{ "key": "/library/parts/9001/file.m4b" }] }]
                            }
                        ]
                    }
                }))
            }),
        )
        .fallback(
            move |headers: HeaderMap,
                  uri: axum::http::Uri,
                  Query(q): Query<HashMap<String, String>>| {
                let pushed_c = pushed_c.clone();
                async move {
                    if uri.path() == "/:/timeline" {
                        assert_eq!(headers.get("x-plex-token").unwrap(), "plex-tok");
                        pushed_c.lock().unwrap().push(q);
                        StatusCode::OK
                    } else {
                        StatusCode::NOT_FOUND
                    }
                }
            },
        );

    let (base_url, handle) = spawn_mock(app).await;
    let cfg = MediaServerConfig {
        id: "p1".into(),
        name: "My Plex".into(),
        kind: MediaServerKind::Plex,
        base_url,
        api_token: "plex-tok".into(),
        user_id: None,
        sync_direction: SyncDirection::TwoWay,
        enabled: true,
    };
    let conn = build_connector(&cfg);
    assert_eq!(conn.kind(), MediaServerKind::Plex);

    let probe = conn.probe().await.unwrap();
    assert!(probe.ok);
    assert_eq!(probe.server_name, "HomePlex");
    assert_eq!(probe.version, "1.41.0");
    assert_eq!(probe.library_count, 2);

    let libs = conn.list_libraries().await.unwrap();
    assert_eq!(libs[0].kind, RemoteMediaKind::Audiobook);
    assert_eq!(libs[1].kind, RemoteMediaKind::Comic);

    let items = conn.list_items("1").await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].remote_id, "9001");
    assert_eq!(items[0].isbn.as_deref(), Some("9780441172719"));
    assert_eq!(items[0].position_ms, 150_000);
    assert_eq!(items[0].duration_ms, Some(600_000));
    assert!((items[0].progress_pct - 25.0).abs() < 0.01);
    assert_eq!(items[0].updated_at_ms, 1_700_000_000_000);
    assert!(items[0].cover_url.is_some());
    assert!(items[0].stream_url.is_some());

    conn.push_progress(&ProgressPushRequest {
        remote_id: "9001".into(),
        position_ms: 300_000,
        duration_ms: Some(600_000),
        page_num: None,
        total_pages: None,
        is_finished: false,
    })
    .await
    .unwrap();

    conn.push_progress(&ProgressPushRequest {
        remote_id: "9001".into(),
        position_ms: 600_000,
        duration_ms: Some(600_000),
        page_num: None,
        total_pages: None,
        is_finished: true,
    })
    .await
    .unwrap();

    let recorded = pushed.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].get("state").unwrap(), "paused");
    assert_eq!(recorded[0].get("time").unwrap(), "300000");
    assert_eq!(recorded[0].get("viewCount").unwrap(), "0");
    assert_eq!(recorded[1].get("state").unwrap(), "stopped");
    assert_eq!(recorded[1].get("viewCount").unwrap(), "1");

    handle.abort();
}

#[tokio::test]
async fn jellyfin_and_emby_connectors_mock_round_trip() {
    for (kind, expected_header, expected_substr) in [
        (MediaServerKind::Jellyfin, "authorization", "MediaBrowser"),
        (MediaServerKind::Emby, "x-emby-token", "mb-tok"),
    ] {
        let progress_calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let stopped_calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let pc = progress_calls.clone();
        let sc = stopped_calls.clone();

        let app = Router::new()
            .route(
                "/System/Info",
                get(move |headers: HeaderMap| async move {
                    let val = headers.get(expected_header).unwrap().to_str().unwrap();
                    assert!(val.contains(expected_substr), "header mismatch: {val}");
                    Json(json!({ "ServerName": kind.display_name(), "Version": "10.9.11" }))
                }),
            )
            .route(
                "/Users/u1/Views",
                get(|| async {
                    Json(json!({
                        "Items": [
                            { "Id": "lib-audio", "Name": "Audiobooks", "CollectionType": "audiobooks" },
                            { "Id": "lib-books", "Name": "Books", "CollectionType": "books" }
                        ]
                    }))
                }),
            )
            .route(
                "/Users/u1/Items",
                get(|| async {
                    Json(json!({
                        "Items": [
                            {
                                "Id": "item-42",
                                "Name": "The Hobbit",
                                "Type": "AudioBook",
                                "Artists": ["J.R.R. Tolkien"],
                                "SeriesName": "Middle-earth",
                                "ProviderIds": { "Isbn": "9780547928227" },
                                "RunTimeTicks": 1_000_000_000_u64,
                                "UserData": {
                                    "PlaybackPositionTicks": 250_000_000_u64,
                                    "Played": false,
                                    "LastPlayedDate": "2025-02-01T12:00:00Z"
                                }
                            }
                        ]
                    }))
                }),
            )
            .route(
                "/Sessions/Playing/Progress",
                post(move |Json(body): Json<Value>| {
                    let pc = pc.clone();
                    async move {
                        pc.lock().unwrap().push(body);
                        StatusCode::NO_CONTENT
                    }
                }),
            )
            .route(
                "/Sessions/Playing/Stopped",
                post(move |Json(body): Json<Value>| {
                    let sc = sc.clone();
                    async move {
                        sc.lock().unwrap().push(body);
                        StatusCode::NO_CONTENT
                    }
                }),
            );

        let (base_url, handle) = spawn_mock(app).await;
        let cfg = MediaServerConfig {
            id: kind.as_str().into(),
            name: kind.display_name().into(),
            kind,
            base_url,
            api_token: "mb-tok".into(),
            user_id: Some("u1".into()),
            sync_direction: SyncDirection::TwoWay,
            enabled: true,
        };
        let conn = build_connector(&cfg);
        let probe = conn.probe().await.unwrap();
        assert!(probe.ok);
        assert_eq!(probe.library_count, 2);

        let items = conn.list_items("lib-audio").await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].duration_ms, Some(100_000));
        assert_eq!(items[0].position_ms, 25_000);
        assert!((items[0].progress_pct - 25.0).abs() < 0.01);
        assert_eq!(items[0].isbn.as_deref(), Some("9780547928227"));
        assert!(items[0].updated_at_ms > 0);

        conn.push_progress(&ProgressPushRequest {
            remote_id: "item-42".into(),
            position_ms: 100_000,
            duration_ms: Some(100_000),
            page_num: None,
            total_pages: None,
            is_finished: true,
        })
        .await
        .unwrap();

        let p = progress_calls.lock().unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0]["PositionTicks"], json!(ms_to_ticks(100_000)));
        let s = stopped_calls.lock().unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0]["ItemId"], json!("item-42"));

        handle.abort();
    }
}

#[tokio::test]
async fn audiobookshelf_connector_mock_round_trip() {
    let patched = Arc::new(Mutex::new(Vec::<Value>::new()));
    let pc = patched.clone();

    let app = Router::new()
        .route(
            "/api/libraries",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers.get("authorization").unwrap(), "Bearer abs-tok");
                Json(json!({
                    "libraries": [
                        { "id": "abs-lib-1", "name": "Main Audio", "mediaType": "book" }
                    ]
                }))
            }),
        )
        .route(
            "/api/libraries/{id}/items",
            get(|Path(id): Path<String>| async move {
                assert_eq!(id, "abs-lib-1");
                Json(json!({
                    "results": [
                        {
                            "id": "li-99",
                            "media": {
                                "duration": 1200.0,
                                "metadata": {
                                    "title": "Neuromancer",
                                    "authors": [{ "name": "William Gibson" }],
                                    "series": [{ "name": "Sprawl" }],
                                    "isbn": "9780441569595"
                                }
                            }
                        }
                    ]
                }))
            }),
        )
        .route(
            "/api/me/progress/{id}",
            get(|Path(id): Path<String>| async move {
                assert_eq!(id, "li-99");
                Json(json!({
                    "currentTime": 300.5,
                    "duration": 1200.0,
                    "progress": 0.250416,
                    "isFinished": false,
                    "lastUpdate": 1_710_000_000_000_i64
                }))
            })
            .patch(move |Path(id): Path<String>, Json(body): Json<Value>| {
                let pc = pc.clone();
                async move {
                    assert_eq!(id, "li-99");
                    pc.lock().unwrap().push(body);
                    StatusCode::OK
                }
            }),
        );

    let (base_url, handle) = spawn_mock(app).await;
    let cfg = MediaServerConfig {
        id: "abs".into(),
        name: "ABS".into(),
        kind: MediaServerKind::Audiobookshelf,
        base_url,
        api_token: "abs-tok".into(),
        user_id: None,
        sync_direction: SyncDirection::TwoWay,
        enabled: true,
    };
    let conn = build_connector(&cfg);
    let probe = conn.probe().await.unwrap();
    assert_eq!(probe.library_count, 1);

    let items = conn.list_items("abs-lib-1").await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].position_ms, 300_500);
    assert_eq!(items[0].duration_ms, Some(1_200_000));
    assert_eq!(items[0].authors, vec!["William Gibson"]);
    assert_eq!(items[0].series.as_deref(), Some("Sprawl"));

    conn.push_progress(&ProgressPushRequest {
        remote_id: "li-99".into(),
        position_ms: 600_000,
        duration_ms: Some(1_200_000),
        page_num: None,
        total_pages: None,
        is_finished: false,
    })
    .await
    .unwrap();

    let patched_body = patched.lock().unwrap();
    assert_eq!(patched_body.len(), 1);
    assert_eq!(patched_body[0]["currentTime"], json!(600.0));
    assert_eq!(patched_body[0]["duration"], json!(1200.0));
    assert_eq!(patched_body[0]["progress"], json!(0.5));
    assert_eq!(patched_body[0]["isFinished"], json!(false));

    handle.abort();
}

#[tokio::test]
async fn kavita_and_komga_connectors_mock_round_trip() {
    // Kavita
    let kavita_pushed = Arc::new(Mutex::new(Vec::<Value>::new()));
    let kp = kavita_pushed.clone();
    let kavita_app = Router::new()
        .route(
            "/api/Library/libraries",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers.get("x-api-key").unwrap(), "kav-key");
                Json(json!([{ "id": 7, "name": "Light Novels", "type": 4 }]))
            }),
        )
        .route(
            "/api/Series/all-v2",
            post(|| async {
                Json(json!([{
                    "id": 10,
                    "chapterId": 55,
                    "libraryId": 7,
                    "name": "Spice and Wolf",
                    "pagesRead": 40,
                    "pages": 200,
                    "format": 3,
                    "latestReadDate": "2025-03-01T10:00:00Z"
                }]))
            }),
        )
        .route(
            "/api/Reader/progress",
            post(move |Json(body): Json<Value>| {
                let kp = kp.clone();
                async move {
                    kp.lock().unwrap().push(body);
                    StatusCode::OK
                }
            }),
        );

    let (kav_url, kav_handle) = spawn_mock(kavita_app).await;
    let kav_conn = build_connector(&MediaServerConfig {
        id: "kav".into(),
        name: "Kavita".into(),
        kind: MediaServerKind::Kavita,
        base_url: kav_url,
        api_token: "kav-key".into(),
        user_id: None,
        sync_direction: SyncDirection::TwoWay,
        enabled: true,
    });
    assert_eq!(kav_conn.probe().await.unwrap().library_count, 1);
    let kav_items = kav_conn.list_items("7").await.unwrap();
    assert_eq!(kav_items.len(), 1);
    assert_eq!(kav_items[0].remote_id, "10:55");
    assert_eq!(kav_items[0].page_num, Some(40));
    assert_eq!(kav_items[0].total_pages, Some(200));
    assert_eq!(kav_items[0].kind, RemoteMediaKind::Ebook);

    kav_conn
        .push_progress(&ProgressPushRequest {
            remote_id: "10:55".into(),
            position_ms: 0,
            duration_ms: None,
            page_num: Some(120),
            total_pages: Some(200),
            is_finished: false,
        })
        .await
        .unwrap();
    {
        let k_body = kavita_pushed.lock().unwrap();
        assert_eq!(k_body[0]["chapterId"], json!(55));
        assert_eq!(k_body[0]["pageNum"], json!(120));
        assert_eq!(k_body[0]["bookScrollId"], json!("page-120"));
    }
    kav_handle.abort();

    // Komga
    let komga_pushed = Arc::new(Mutex::new(Vec::<Value>::new()));
    let kgp = komga_pushed.clone();
    let komga_app = Router::new()
        .route(
            "/api/v1/libraries",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers.get("x-api-key").unwrap(), "kom-key");
                Json(json!([{ "id": "LIB1", "name": "Comics" }]))
            }),
        )
        .route(
            "/api/v1/books",
            get(|| async {
                Json(json!({
                    "content": [{
                        "id": "BOOK1",
                        "libraryId": "LIB1",
                        "seriesTitle": "Watchmen",
                        "metadata": {
                            "title": "Watchmen #1",
                            "authors": [{ "name": "Alan Moore" }],
                            "isbn": "9781779501127"
                        },
                        "media": { "pagesCount": 100, "mediaType": "application/zip" },
                        "readProgress": {
                            "page": 25,
                            "completed": false,
                            "lastModified": "2025-03-02T08:00:00Z"
                        }
                    }]
                }))
            }),
        )
        .route(
            "/api/v1/books/{id}/read-progress",
            patch(move |Path(id): Path<String>, Json(body): Json<Value>| {
                let kgp = kgp.clone();
                async move {
                    assert_eq!(id, "BOOK1");
                    kgp.lock().unwrap().push(body);
                    StatusCode::NO_CONTENT
                }
            }),
        );

    let (kom_url, kom_handle) = spawn_mock(komga_app).await;
    let kom_conn = build_connector(&MediaServerConfig {
        id: "kom".into(),
        name: "Komga".into(),
        kind: MediaServerKind::Komga,
        base_url: kom_url,
        api_token: "kom-key".into(),
        user_id: None,
        sync_direction: SyncDirection::TwoWay,
        enabled: true,
    });
    assert_eq!(kom_conn.probe().await.unwrap().library_count, 1);
    let kom_items = kom_conn.list_items("LIB1").await.unwrap();
    assert_eq!(kom_items.len(), 1);
    assert_eq!(kom_items[0].page_num, Some(25));
    assert_eq!(kom_items[0].total_pages, Some(100));
    assert_eq!(kom_items[0].kind, RemoteMediaKind::Comic);

    kom_conn
        .push_progress(&ProgressPushRequest {
            remote_id: "BOOK1".into(),
            position_ms: 0,
            duration_ms: None,
            page_num: Some(100),
            total_pages: Some(100),
            is_finished: true,
        })
        .await
        .unwrap();
    let kg_body = komga_pushed.lock().unwrap();
    assert_eq!(kg_body[0]["page"], json!(100));
    assert_eq!(kg_body[0]["completed"], json!(true));
    kom_handle.abort();
}

#[tokio::test]
async fn sync_engine_bidirectional_whispersync_and_modes() {
    let tmp = TempDir::new().unwrap();
    let lib = Library::create(tmp.path().join("lib")).await.unwrap();
    let lib_id = library_uuid(&lib).await.unwrap();

    // Book 1: matched by exact ISBN (will pull newer remote audiobook progress + bridge to EPUB anchor)
    let mut ids1 = BTreeMap::new();
    ids1.insert("isbn".to_string(), "978-0-441-17271-9".to_string());
    let book1 = lib
        .add_book(NewBook {
            title: "Dune".into(),
            authors: vec!["Frank Herbert".into()],
            identifiers: ids1,
            ..Default::default()
        })
        .await
        .unwrap();

    // Book 2: matched by normalized title + author fallback (local is newer -> push to remote)
    let book2 = lib
        .add_book(NewBook {
            title: "Foundation".into(),
            authors: vec!["Isaac Asimov".into()],
            ..Default::default()
        })
        .await
        .unwrap();

    let mut store = AnchorStore::open(tmp.path().join("anchors.json")).unwrap();
    let b2_uuid = book2.uuid.clone().unwrap();
    store
        .record_mark(ReadingMark::new(
            &BookKey::new(&lib_id, &b2_uuid),
            Edition::Faithful,
            "sha-foundation",
            "ch02:p1",
            45_000,
            2_000_000,
        ))
        .unwrap();
    store.save().unwrap();

    // Build a Read-Along Timeline for Book 1 to exercise Whispersync bridging.
    let timeline_b1 = Timeline::from_passages(
        Edition::Faithful,
        "sha-dune-m4b",
        120_000,
        vec![
            TimelinePassage {
                start_ms: 0,
                end_ms: 60_000,
                keys: vec!["ch01:p1".into()],
                chapter: "Chapter 1".into(),
                text: "A beginning is the time...".into(),
                kind: ReadAlongPassageKind::Source,
                utf8_start: None,
                utf8_end: None,
                utf16_start: None,
                utf16_end: None,
            },
            TimelinePassage {
                start_ms: 60_000,
                end_ms: 120_000,
                keys: vec!["ch02:p1".into()],
                chapter: "Chapter 2".into(),
                text: "In the week before...".into(),
                kind: ReadAlongPassageKind::Source,
                utf8_start: None,
                utf8_end: None,
                utf16_start: None,
                utf16_end: None,
            },
        ],
    )
    .unwrap();
    let mut timelines = HashMap::new();
    timelines.insert(book1.id, timeline_b1);

    let pushed = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let pc = pushed.clone();
    let app = Router::new()
        .route(
            "/api/libraries/l1/items",
            get(|| async {
                Json(json!({
                    "results": [
                        {
                            "id": "dune-abs",
                            "media": {
                                "duration": 120.0,
                                "metadata": {
                                    "title": "Dune (Unabridged)",
                                    "authors": [{ "name": "Different Format Author" }],
                                    "isbn": "9780441172719"
                                }
                            },
                            "userMediaProgress": {
                                "currentTime": 75.0,
                                "duration": 120.0,
                                "progress": 0.625,
                                "isFinished": false,
                                "lastUpdate": 3_000_000_i64
                            }
                        },
                        {
                            "id": "foundation-abs",
                            "media": {
                                "duration": 180.0,
                                "metadata": {
                                    "title": "foundation!",
                                    "authors": [{ "name": "isaac asimov" }]
                                }
                            },
                            "userMediaProgress": {
                                "currentTime": 10.0,
                                "duration": 180.0,
                                "progress": 0.05,
                                "isFinished": false,
                                "lastUpdate": 1_000_000_i64
                            }
                        },
                        {
                            "id": "unknown-abs",
                            "media": {
                                "duration": 60.0,
                                "metadata": { "title": "Not In Library", "authors": [{ "name": "Nobody" }] }
                            }
                        }
                    ]
                }))
            }),
        )
        .route(
            "/api/me/progress/{id}",
            get(|| async { StatusCode::NOT_FOUND }).patch(
                move |Path(id): Path<String>, Json(body): Json<Value>| {
                    let pc = pc.clone();
                    async move {
                        pc.lock().unwrap().push((id, body));
                        StatusCode::OK
                    }
                },
            ),
        );

    let (base_url, handle) = spawn_mock(app).await;
    let conn = build_connector(&MediaServerConfig {
        id: "abs-sync".into(),
        name: "ABS Sync".into(),
        kind: MediaServerKind::Audiobookshelf,
        base_url,
        api_token: "tok".into(),
        user_id: None,
        sync_direction: SyncDirection::TwoWay,
        enabled: true,
    });

    // 1. PullOnly should pull Dune & bridge to ch02:p1, NOT push Foundation.
    let pull_engine = MediaSyncEngine::new(SyncDirection::PullOnly);
    let r_pull = pull_engine
        .sync_library_with_timelines(conn.as_ref(), &lib, &mut store, "l1", &timelines, 4_000_000)
        .await
        .unwrap();
    assert_eq!(r_pull.matched, 2);
    assert_eq!(r_pull.unmatched, 1);
    assert_eq!(r_pull.pulled, 1);
    assert_eq!(r_pull.pushed, 0);
    assert_eq!(r_pull.whispersync_bridged, 1);
    assert!(pushed.lock().unwrap().is_empty());

    let b1_uuid = book1.uuid.clone().unwrap();
    let pulled_mark = store.latest_for_book(&lib_id, &b1_uuid).unwrap();
    assert_eq!(pulled_mark.offset_ms, 75_000);
    assert_eq!(pulled_mark.source_anchor, "ch02:p1");
    assert_eq!(pulled_mark.recording_sha256, "sha-dune-m4b");

    // 2. PushOnly should push Foundation (2_000_000 > 1_000_000) and leave Dune unchanged.
    let push_engine = MediaSyncEngine::new(SyncDirection::PushOnly);
    let r_push = push_engine
        .sync_library_with_timelines(conn.as_ref(), &lib, &mut store, "l1", &timelines, 4_000_000)
        .await
        .unwrap();
    assert_eq!(r_push.pushed, 1);
    assert_eq!(r_push.pulled, 0);
    assert_eq!(r_push.unchanged, 1);
    {
        let pushes = pushed.lock().unwrap();
        assert_eq!(pushes.len(), 1);
        assert_eq!(pushes[0].0, "foundation-abs");
        assert_eq!(pushes[0].1["currentTime"], json!(45.0));
    }

    // 3. Re-running TwoWay after Dune is synced sees Foundation pushed again (mock doesn't mutate) and Dune unchanged.
    let two_way = MediaSyncEngine::new(SyncDirection::TwoWay);
    let r_two = two_way
        .sync_library_with_timelines(conn.as_ref(), &lib, &mut store, "l1", &timelines, 5_000_000)
        .await
        .unwrap();
    assert_eq!(r_two.pulled, 0);
    assert_eq!(r_two.pushed, 1);
    assert_eq!(r_two.unchanged, 1);

    handle.abort();
}

#[tokio::test]
async fn export_for_media_server_writes_nfo_desc_abs_cover_and_formats() {
    let tmp = TempDir::new().unwrap();
    let lib = Library::create(tmp.path().join("calibre-lib")).await.unwrap();

    let src_audio = tmp.path().join("dune.m4b");
    fs::write(&src_audio, b"FAKE_M4B_BYTES").unwrap();

    let mut ids = BTreeMap::new();
    ids.insert("isbn".to_string(), "9780441172719".to_string());
    let book = lib
        .add_book(NewBook {
            title: "Dune & Messiah".into(),
            authors: vec!["Frank Herbert".into()],
            tags: vec!["Sci-Fi".into(), "Classic".into()],
            series: Some("Dune Chronicles".into()),
            series_index: Some(1.0),
            publisher: Some("Chilton Books".into()),
            comments: Some("<p>A desert planet &amp; spice.</p>".into()),
            rating: Some(10),
            languages: vec!["eng".into()],
            identifiers: ids,
            format_files: vec![src_audio],
        })
        .await
        .unwrap();

    // Place a cover.jpg inside the Calibre book directory.
    let cover_path = lib.root().join(&book.path).join("cover.jpg");
    fs::write(&cover_path, b"\xff\xd8\xff\xe0FAKEJPEG").unwrap();

    let out_dir = tmp.path().join("export");
    let report = export_for_media_server(&lib, &out_dir, MediaServerKind::Audiobookshelf)
        .await
        .unwrap();
    assert_eq!(report.books_exported, 1);
    assert_eq!(report.files_exported, 1);
    assert_eq!(report.covers_copied, 1);
    assert_eq!(report.nfo_written, 1);
    assert_eq!(report.desc_written, 1);
    assert_eq!(report.abs_metadata_written, 1);
    assert!(report.errors.is_empty());

    let book_out = out_dir
        .join("Frank Herbert")
        .join("Dune Chronicles")
        .join("Dune & Messiah");
    assert!(book_out.join("cover.jpg").is_file());
    assert!(
        fs::read_dir(&book_out)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.path().extension().and_then(|x| x.to_str()) == Some("m4b"))
    );

    let nfo = fs::read_to_string(book_out.join("book.nfo")).unwrap();
    assert!(nfo.contains("<book>"));
    assert!(nfo.contains("<title>Dune &amp; Messiah</title>"));
    assert!(nfo.contains("<author>Frank Herbert</author>"));
    assert!(nfo.contains("<series>Dune Chronicles</series>"));
    assert!(nfo.contains("<isbn>9780441172719</isbn>"));
    assert!(nfo.contains("<genre>Sci-Fi</genre>"));
    assert!(nfo.contains("</book>"));

    let desc = fs::read_to_string(book_out.join("desc.txt")).unwrap();
    assert!(desc.contains("desert planet"));
    assert!(!desc.contains("<p>"));

    let abs_raw = fs::read_to_string(book_out.join("metadata.json")).unwrap();
    let abs: Value = serde_json::from_str(&abs_raw).unwrap();
    assert_eq!(abs["title"], json!("Dune & Messiah"));
    assert_eq!(abs["authors"], json!(["Frank Herbert"]));
    assert_eq!(abs["series"], json!(["Dune Chronicles #1"]));
    assert_eq!(abs["isbn"], json!("9780441172719"));
    assert_eq!(abs["publisher"], json!("Chilton Books"));
    assert_eq!(abs["language"], json!("eng"));
}
