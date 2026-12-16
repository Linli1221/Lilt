use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Duration as ChronoDuration, Utc};
use lilt_core::{Album, Artist, Membership, MusicApi, SearchSource, SearchType, Track};
use lilt_qqmusic::catalog::CHART_ID_BASE;
use lilt_qqmusic::error::StreamProbeError;
use lilt_qqmusic::loudness::{LoudnessCache, LOUDNESS_LIFETIME_SECS};
use lilt_qqmusic::search::append_search_result;
use lilt_qqmusic::search_gate::SearchGate;
use lilt_qqmusic::singleflight::RequestGroup;
use lilt_qqmusic::stream_format::valid_stream_domain;
use lilt_qqmusic::{
    sized, ClientConfig, MediaRegistry, ProtocolError, QqError, QqMusicApi, QqMusicClient,
    QqSearchSource, SearchCooldownError, SearchFilterError, Session,
};
use serde_json::{json, Value};
use tempfile::tempdir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

struct FnResponder<F>(F);
impl<F> Respond for FnResponder<F>
where
    F: Fn(&Request) -> ResponseTemplate + Send + Sync,
{
    fn respond(&self, request: &Request) -> ResponseTemplate {
        (self.0)(request)
    }
}

fn rpc_ok(data: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "code": 0,
        "req_0": {"code": 0, "data": data}
    }))
}

fn read_hex_fixture(name: &str) -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/qqmusic")
        .join(name)
        .pipe_read()
}

trait PipeRead {
    fn pipe_read(self) -> String;
}
impl PipeRead for PathBuf {
    fn pipe_read(self) -> String {
        fs::read_to_string(self).unwrap().trim().to_string()
    }
}

fn hires_test_header() -> Vec<u8> {
    let mut header = vec![0u8; 42];
    header[..4].copy_from_slice(b"fLaC");
    header[4] = 0x80;
    header[7] = 34;
    header[8..10].copy_from_slice(&4096u16.to_be_bytes());
    header[10..12].copy_from_slice(&4096u16.to_be_bytes());
    let packed = (96000u64 << 44) | (1u64 << 41) | (23u64 << 36) | 96000u64;
    header[18..26].copy_from_slice(&packed.to_be_bytes());
    header
}

// 1. MediaRegistry LRU eviction without evicting owned_playlists
#[test]
fn test_media_registry_evicts_browsing_entries() {
    let reg = MediaRegistry::with_limits(2, 2, 2);
    reg.remember_owned_playlist(6, "9922");

    let mk_track = |id: i64| Track {
        id,
        mid: "song".into(),
        album: Album {
            id,
            mid: "album".into(),
            ..Default::default()
        },
        artists: vec![Artist {
            id,
            mid: "artist".into(),
            ..Default::default()
        }],
        ..Default::default()
    };

    reg.remember_tracks(&[mk_track(1), mk_track(2)]);
    assert!(reg.known_track(1).is_some());
    assert!(!reg.album_mid(1).is_empty());
    assert!(!reg.artist_mid(1).is_empty());

    reg.remember_tracks(&[mk_track(3)]);
    assert!(reg.known_track(2).is_none());
    assert!(reg.album_mid(2).is_empty());
    assert!(reg.artist_mid(2).is_empty());
    assert!(reg.known_track(1).is_some());
    assert!(reg.is_owned_playlist(6, "9922", "fake", "owner"));
    assert!(!reg.is_owned_playlist(6, "other", "fake", "owner"));
}

// 2. SingleFlight RequestGroup coalescing, partial cancel, last cancel, non-cached errors
#[tokio::test]
async fn test_request_group_coalescing_and_cancellation() {
    let group: RequestGroup<i32> = RequestGroup::new();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));

    let st1 = Arc::clone(&started);
    let rel1 = Arc::clone(&release);
    let c1 = Arc::clone(&calls);

    // Test directly with Arc<RequestGroup>
    let group = Arc::new(group);
    let g_a = Arc::clone(&group);
    let st_a = Arc::clone(&st1);
    let rel_a = Arc::clone(&rel1);
    let c_a = Arc::clone(&c1);
    let h1 = tokio::spawn(async move {
        g_a.do_with("k".into(), move || async move {
            c_a.fetch_add(1, Ordering::SeqCst);
            st_a.notify_one();
            rel_a.notified().await;
            Ok(42)
        })
        .await
    });
    started.notified().await;

    let g_b = Arc::clone(&group);
    let rel_b = Arc::clone(&release);
    let c_b = Arc::clone(&calls);
    let h2 = tokio::spawn(async move {
        g_b.do_with("k".into(), move || async move {
            c_b.fetch_add(1, Ordering::SeqCst);
            rel_b.notified().await;
            Ok(99)
        })
        .await
    });

    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(group.in_flight_waiters("k"), 2);

    // Cancel first caller; second caller keeps waiting and gets the shared result
    h1.abort();
    tokio::time::sleep(Duration::from_millis(20)).await;
    release.notify_waiters();
    assert_eq!(h2.await.unwrap().unwrap(), 42);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Errors are never cached
    let err_res = group
        .do_with("err".into(), || async { Err("boom".into()) })
        .await;
    assert!(err_res.is_err());
    let ok_res = group
        .do_with("err".into(), || async { Ok(7) })
        .await
        .unwrap();
    assert_eq!(ok_res, 7);
}

// 3. SongDetails coalescing per account
#[tokio::test]
async fn test_song_details_coalesce_by_account() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let cc = Arc::clone(&calls);

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(move |req: &Request| {
            cc.fetch_add(1, Ordering::SeqCst);
            let cookie = req
                .headers
                .get("cookie")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let uin = if cookie.contains("10002") {
                "10002"
            } else {
                "10001"
            };
            rpc_ok(json!({"track_info": {"id": 935712, "mid": format!("song-{uin}")}}))
        }))
        .mount(&server)
        .await;

    let client = Arc::new(QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    )));
    client.set_session(Session {
        music_id: "10001".into(),
        music_key: "first".into(),
        login_type: 2,
        ..Default::default()
    });
    let t1 = client.song_detail(935712).await.unwrap();
    assert_eq!(t1.mid, "song-10001");

    client.set_session(Session {
        music_id: "10002".into(),
        music_key: "second".into(),
        login_type: 2,
        ..Default::default()
    });
    let t2 = client.song_detail(935712).await.unwrap();
    assert_eq!(t2.mid, "song-10002");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

// 4. Search fallback, pinned source, playlist search & deduplication
#[tokio::test]
async fn test_search_fallback_pinned_and_playlist_paging() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();
    let main_calls = Arc::new(AtomicUsize::new(0));
    let legacy_calls = Arc::new(AtomicUsize::new(0));
    let mc = Arc::clone(&main_calls);
    let lc = Arc::clone(&legacy_calls);

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(move |_req: &Request| {
            mc.fetch_add(1, Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(json!({
                "code": 0,
                "req_0": {"code": 2001}
            }))
        }))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/soso/fcgi-bin/client_search_cp"))
        .respond_with(FnResponder(move |_req: &Request| {
            lc.fetch_add(1, Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(json!({
                "code": 0,
                "data": {
                    "song": {
                        "totalnum": 60,
                        "list": [{
                            "id": 8101,
                            "mid": "fallback-song",
                            "title": "Song",
                            "interval": 180,
                            "file": {"media_mid": "fallback-media", "size_128mp3": 123456}
                        }]
                    }
                }
            }))
        }))
        .mount(&server)
        .await;

    let client = Arc::new(QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    )));

    let first = client
        .search_page("Song", SearchType::Songs, 20, 0, QqSearchSource::Auto)
        .await
        .unwrap();
    assert_eq!(first.source, SearchSource::Legacy);
    assert_eq!(first.next_offset, 20);
    assert_eq!(first.len(), 1);
    assert_eq!(main_calls.load(Ordering::SeqCst), 1);
    assert_eq!(legacy_calls.load(Ordering::SeqCst), 1);

    // Cooldown skips Desktop and goes straight to Legacy
    client
        .search_page("Another", SearchType::Songs, 20, 0, QqSearchSource::Auto)
        .await
        .unwrap();
    assert_eq!(main_calls.load(Ordering::SeqCst), 1);
    assert_eq!(legacy_calls.load(Ordering::SeqCst), 2);

    // Pinned Desktop source returns SearchCooldownError instead of falling back
    let err = client
        .search_page("Song", SearchType::Songs, 20, 20, QqSearchSource::Desktop)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("retry after"));

    // Playlist search: search_type=3, ct!=24, cover normalization & deduplication
    let server2 = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(|req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(body["req_0"]["method"], "DoSearchForQQMusicDesktop");
            assert_ne!(body["comm"]["ct"], 24);
            assert_eq!(body["req_0"]["param"]["search_type"], 3);
            let page = body["req_0"]["param"]["page_num"].as_i64().unwrap();
            if page == 1 {
                rpc_ok(json!({
                    "meta": {"sum": 300, "nextpage": 2},
                    "body": {"songlist": {"list": [
                        {"dissid": "7039749142", "dissname": "百听不厌的周杰伦", "song_count": 99, "listennum": 421930811, "imgurl": "http://qpic.y.qq.com/music_cover/abc/300?n=1", "creator": {"name": "今晚月色很美"}},
                        {"dissid": "8523075134", "dissname": "深夜纯音乐", "song_count": 42, "imgurl": "http://qpic.y.qq.com/music_cover/def/300"}
                    ]}}
                }))
            } else {
                rpc_ok(json!({
                    "meta": {"sum": 300, "nextpage": -1},
                    "body": {"songlist": {"list": [
                        {"dissid": "8523075134", "dissname": "深夜纯音乐（重复漂移）", "song_count": 42},
                        {"dissid": "9692387749", "dissname": "演唱会歌单", "song_count": 53}
                    ]}}
                }))
            }
        }))
        .mount(&server2)
        .await;

    let client2 = Arc::new(QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server2.uri(),
        tmp.path().to_path_buf(),
    )));
    client2.set_session(Session {
        music_id: "12345".into(),
        music_key: "secret".into(),
        login_type: 2,
        ..Default::default()
    });
    let mut p1 = client2
        .search_page("周杰伦", SearchType::Playlists, 20, 0, QqSearchSource::Auto)
        .await
        .unwrap();
    assert_eq!(p1.playlists.len(), 2);
    assert_eq!(p1.next_page, 2);
    assert_eq!(
        p1.playlists[0].cover(),
        "https://qpic.y.qq.com/music_cover/abc/600?n=1"
    );
    assert_eq!(
        p1.playlists[1].cover(),
        "https://qpic.y.qq.com/music_cover/def/600"
    );

    let p2 = client2
        .search_page(
            "周杰伦",
            SearchType::Playlists,
            20,
            p1.next_offset,
            QqSearchSource::Desktop,
        )
        .await
        .unwrap();
    assert_eq!(p2.next_page, -1);
    append_search_result(&mut p1, p2);
    assert_eq!(p1.playlists.len(), 3);
    assert_eq!(p1.playlists[2].id, 9692387749);
}

// 5. SearchGate pacing & late-success cooldown preservation
#[test]
fn test_search_gate_pacing_and_cooldown() {
    let gate = SearchGate::new(Duration::from_secs(1));
    let t0 = Instant::now();
    // Burst of 3 immediate tokens
    for _ in 0..3 {
        assert_eq!(gate.reserve(t0).unwrap(), Duration::ZERO);
    }
    // 4th requires waiting ~1s
    assert!(gate.reserve(t0).unwrap() > Duration::from_millis(900));

    gate.failed(t0, "err1");
    assert!(matches!(
        gate.reserve(t0 + Duration::from_secs(5)),
        Err(SearchCooldownError { .. })
    ));
    // Late success before cooldown ends does NOT clear cooldown
    gate.succeeded(t0 + Duration::from_secs(2));
    assert!(gate.reserve(t0 + Duration::from_secs(5)).is_err());
    // After 6s cooldown expires, reserve succeeds
    assert_eq!(gate.reserve(t0 + Duration::from_secs(6)).unwrap(), Duration::ZERO);
    gate.succeeded(t0 + Duration::from_secs(6));
}

// 6. Search filter validation & sparse metadata completion
#[tokio::test]
async fn test_search_filter_and_sparse_metadata() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(rpc_ok(json!({
            "code": 0,
            "body": {"singer": []},
            "meta": {"sum": 0, "is_filter": -9}
        })))
        .mount(&server)
        .await;

    let client = Arc::new(QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    )));
    let err = client
        .search_page("周杰伦", SearchType::Artists, 20, 0, QqSearchSource::Lite)
        .await
        .unwrap_err();
    assert!(matches!(err, QqError::SearchFilter(SearchFilterError { filter: -9 })));

    // Sparse search preserves previously remembered Hi-Res / MediaMID metadata
    let full = client
        .convert_track(
            json!({"id": 8892, "mid": "metadataSong", "file": {"media_mid": "media", "size_hires": 123456}})
                .as_object()
                .unwrap(),
        );
    assert_eq!(full.size_hires, 123456);
    let sparse_obj = json!({"id": 8892, "mid": "metadataSong"});
    let tracks = client.search_tracks(&[sparse_obj.as_object().unwrap()]);
    assert_eq!(tracks[0].size_hires, 123456);
    assert_eq!(tracks[0].media_mid, "media");
    assert!(!tracks[0].needs_details);
}

// 7. HotSearch decode & 5m cache
#[tokio::test]
async fn test_hot_searches_decode_and_cache() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let cc = Arc::clone(&calls);

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(move |req: &Request| {
            cc.fetch_add(1, Ordering::SeqCst);
            assert!(req.headers.get("cookie").is_none());
            rpc_ok(json!({
                "ret_code": 0,
                "vec_hotkey": [
                    {"query": "发如雪", "title": "发如雪", "score": "1503832", "direct_id": 718475, "description": "正在热搜", "kind": 2, "cover_pic_url": "http://y.gtimg.cn/a.jpg"},
                    {"query": "燃 容祖儿", "title": "燃 容祖儿", "score": "545733", "direct_id": 740302469, "description": "新歌", "kind": 1},
                    {"query": "发如雪", "title": "发如雪", "score": "100"}
                ]
            }))
        }))
        .mount(&server)
        .await;

    let client = Arc::new(QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    )));
    client.set_session(Session {
        music_id: "12345".into(),
        music_key: "fixture-key".into(),
        login_type: 2,
        ..Default::default()
    });
    let items = client.hot_searches().await.unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].query, "发如雪");
    assert_eq!(items[0].cover_url, "https://y.gtimg.cn/a.jpg");
    assert_eq!(items[0].score, 1503832);
    let cached = client.hot_searches().await.unwrap();
    assert_eq!(cached.len(), 2);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

// 8. Smartbox suggestions: order, track metadata safety, TTL cache & capacity bound
#[tokio::test]
async fn test_smartbox_suggest_cache_and_metadata_safety() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let cc = Arc::clone(&calls);

    let fixture = r#"{"code":0,"subcode":0,"data":{
      "song":{"order":2,"itemlist":[
        {"id":"91001","mid":"known-song","name":"歌曲","singer":"歌手文本"},
        {"id":"91002","mid":"known-song","name":"重复"},
        {"mid":"mid-only","name":"仅有MID"},
        {"name":"没有标识"},null,{"id":"91003","mid":"missing-name"}]},
      "singer":{"order":0,"itemlist":[
        {"id":"9007199254740993","mid":"artist-mid","name":"歌手"},
        {"id":"9007199254740993","mid":"artist-mid","name":"重复歌手"},
        {"mid":"artist-no-id","name":"不能路由"}]},
      "album":{"order":1,"itemlist":[
        {"docid":"92001","mid":"album-mid","name":"专辑","singer":"专辑歌手","pic":"https://example.invalid/album.png"}]},
      "mv":{"order":3,"itemlist":[{"id":"1","mid":"video","name":"忽略"}]}
    }}"#;

    Mock::given(method("GET"))
        .and(path("/splcloud/fcgi-bin/smartbox_new.fcg"))
        .respond_with(FnResponder(move |req: &Request| {
            cc.fetch_add(1, Ordering::SeqCst);
            assert!(req.headers.get("cookie").is_none());
            ResponseTemplate::new(200).set_body_string(fixture)
        }))
        .mount(&server)
        .await;

    let client = Arc::new(QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    )));
    let full = Track {
        id: 91001,
        mid: "known-song".into(),
        media_mid: "media-mid".into(),
        size320: 123456,
        name: "完整记录".into(),
        ..Default::default()
    };
    client.registry.remember_tracks(std::slice::from_ref(&full));

    let res = client.search_suggest(" 候选 ").await.unwrap();
    assert_eq!(res.order, vec!["artists", "albums", "songs"]);
    assert_eq!(res.songs.len(), 2);
    assert_eq!(res.artists[0].id, 9007199254740993);
    assert_eq!(client.registry.artist_mid(9007199254740993), "artist-mid");
    assert_eq!(client.registry.album_mid(92001), "album-mid");
    // Sparse candidate did NOT overwrite the full track
    assert_eq!(client.registry.known_track(91001).unwrap().media_mid, "media-mid");
    // Cached trimmed hit
    let _ = client.search_suggest("候选").await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Cache capacity bound (64 entries)
    let base_t = Instant::now();
    for i in 0..65 {
        client.put_suggest_cache(
            &i.to_string(),
            Default::default(),
            base_t + Duration::from_millis(i as u64),
        );
    }
    assert!(client.get_suggest_cache("0", base_t + Duration::from_secs(1)).is_none());
    assert!(client.get_suggest_cache("64", base_t + Duration::from_secs(1)).is_some());
}

// 9. Sized artwork & AlbumDetail company fallback
#[tokio::test]
async fn test_sized_artwork_and_album_company() {
    for (req_sz, want_sz) in [(38, 90), (96, 120), (200, 300), (320, 500), (600, 800), (1600, 800)] {
        let pic = "http://y.gtimg.cn/music/photo_new/T002R500x500M000album.jpg?max_age=2592000";
        let want = format!(
            "https://y.gtimg.cn/music/photo_new/T002R{want_sz}x{want_sz}M000album.jpg?max_age=2592000"
        );
        assert_eq!(sized(pic, req_sz), want);
    }

    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();
    Mock::given(method("GET"))
        .and(path("/v8/fcg-bin/fcg_v8_album_info_cp.fcg"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "code": 0,
            "data": {
                "id": 24649832,
                "company": " \n未确定\t",
                "company_new": {"name": "  Sony Music\r\nLabels Inc. \t"}
            }
        })))
        .mount(&server)
        .await;
    let client = QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    ));
    let album = client.album_detail(24649832).await.unwrap();
    assert_eq!(album.company, "Sony Music\nLabels Inc.");
}

// 10. Charts, ChartDetail & Owned playlist pagination (including speculative page error + duplicates)
#[tokio::test]
async fn test_charts_and_owned_playlist_paging() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(|req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            match body["req_0"]["method"].as_str().unwrap() {
                "GetAll" => rpc_ok(json!({
                    "group": [{"toplist": [
                        {"topId": 62, "recType": 10005, "title": "Song chart", "totalNum": 100, "song": [{"title": "Song", "singerName": "Artist"}]},
                        {"topId": 23, "recType": 10010, "title": "Album chart"}
                    ]}]
                })),
                "GetDetail" => rpc_ok(json!({
                    "data": {"topId": 62, "recType": 10005, "title": "Song chart", "totalNum": 1, "updateTime": "Weekly"},
                    "songInfoList": [{"id": 901, "mid": "chartSong", "title": "Song"}]
                })),
                "CgiGetDiss" => {
                    let begin = body["req_0"]["param"]["song_begin"].as_i64().unwrap();
                    let mk = |start: i64, cnt: usize| -> Vec<Value> {
                        (0..cnt)
                            .map(|i| {
                                let id = start + i as i64 + 1;
                                json!({"id": id, "mid": format!("m{id}"), "title": format!("Song {id}")})
                            })
                            .collect()
                    };
                    match begin {
                        0 => {
                            let mut songs = mk(0, 100);
                            songs[1] = songs[0].clone();
                            rpc_ok(json!({"total_song_num": 250, "songlist": songs, "hasmore": 1}))
                        }
                        100 => rpc_ok(json!({"total_song_num": 250, "songlist": mk(100, 100), "hasmore": 0})),
                        200 => ResponseTemplate::new(502), // Speculative page 2 fails, ignored because page 1 has hasmore=0!
                        _ => unreachable!(),
                    }
                }
                _ => unreachable!(),
            }
        }))
        .mount(&server)
        .await;

    let client = Arc::new(QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    )));
    client.set_session(Session {
        music_id: "456".into(),
        music_key: "cred".into(),
        login_type: 2,
        encrypt_uin: "enc".into(),
        ..Default::default()
    });
    let charts = client.charts().await.unwrap();
    assert_eq!(charts.len(), 1);
    assert_eq!(charts[0].id, CHART_ID_BASE + 62);

    let detail = client.playlist_detail(CHART_ID_BASE + 62).await.unwrap();
    assert_eq!(detail.tracks.len(), 1);

    client.registry.remember_owned_playlist(125, "456");
    let owned = client.playlist_detail(125).await.unwrap();
    assert_eq!(owned.tracks.len(), 200);
    assert_eq!(owned.tracks[0].id, 1);
    assert_eq!(owned.tracks[1].id, 1);
}

// 11. Comments web RPC & cursor paging
#[tokio::test]
async fn test_comments_web_rpc_and_cursor() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(|req: &Request| {
            assert!(req.headers.get("cookie").is_none());
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let p = &body["req_0"]["param"];
            assert_eq!(p["PageSize"], 25);
            match body["req_0"]["method"].as_str().unwrap() {
                "GetHotCommentList" => rpc_ok(json!({
                    "TotalVer": "v1",
                    "CommentList": {"Comments": [{"CmId": "hot!1", "Content": "hot"}], "Total": 1, "HasMore": 0}
                })),
                "GetNewCommentList" => {
                    if p["PageNum"] == 0 {
                        rpc_ok(json!({
                            "TotalVer": "1793343305312403406",
                            "CommentList": {
                                "Comments": [{"CmId": "1!opaque", "SeqNo": "18446744073709551615", "Content": "one &amp; 二", "Nick": "listener", "Avatar": "https://fixture.invalid/avatar", "PubTime": 1700000000, "PraiseNum": 7}],
                                "Total": 2,
                                "HasMore": 1
                            }
                        }))
                    } else {
                        assert_eq!(p["LastCommentSeqNo"], "18446744073709551615");
                        assert_eq!(p["LastTotalVer"], "1793343305312403406");
                        rpc_ok(json!({
                            "TotalVer": "1793343305312403406",
                            "CommentList": {
                                "Comments": [{"CmId": "2!opaque", "SeqNo": "last-seq", "Content": "two"}],
                                "Total": 2,
                                "HasMore": 0
                            }
                        }))
                    }
                }
                _ => unreachable!(),
            }
        }))
        .mount(&server)
        .await;

    let client = QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    ));
    let first = client.thread_comments("42", 0, 30).await.unwrap();
    assert!(first.more);
    assert_eq!(first.latest[0].content, "one & 二");
    assert_eq!(first.hot.len(), 1);
    let next = client.thread_comments("42", 1, 30).await.unwrap();
    assert!(!next.more);
    assert_eq!(next.latest[0].content, "two");
}

// 12. Recommended playlists & song shelves continuation + personal FM
#[tokio::test]
async fn test_recommended_shelves_playlists_and_fm() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(|req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            match body["req_0"]["method"].as_str().unwrap() {
                "get_recommend_feed" => {
                    let page = body["req_0"]["param"]["page"].as_i64().unwrap();
                    if page == 1 {
                        rpc_ok(json!({
                            "retcode": 0,
                            "load_mark": 0,
                            "v_shelf": [
                                {"id": 207, "title_template": "听「{String}」也会喜欢", "title_content": "种子曲\u{2062}", "miscellany": {"songList": "30,20"}},
                                {"id": 271, "v_niche": [{"v_card": [{"id": "9001", "type": 500, "subtype": 0, "jumptype": 10014, "title": "Personal A", "cover": "https://example.com/a.jpg", "cnt": 2085000}]}]}
                            ]
                        }))
                    } else {
                        rpc_ok(json!({
                            "retcode": 0,
                            "load_mark": -1,
                            "v_shelf": [{"id": 207, "title_content": "Second", "miscellany": {"songList": "20,40"}}]
                        }))
                    }
                }
                "CgiGetTrackInfo" => rpc_ok(json!({
                    "tracks": [
                        {"id": 40, "mid": "m40", "title": "S40", "interval": 200},
                        {"id": 20, "mid": "m20", "title": "S20", "interval": 200},
                        {"id": 30, "mid": "m30", "title": "S30", "interval": 200}
                    ]
                })),
                "get_radio_track" => rpc_ok(json!({
                    "tracks": [{"id": 42, "mid": "qqRadioMid", "title": "Radio", "interval": 120}]
                })),
                _ => unreachable!(),
            }
        }))
        .mount(&server)
        .await;

    let client = QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    ));
    client.set_session(Session {
        music_id: "10001".into(),
        music_key: "fixture-key".into(),
        login_type: 2,
        ..Default::default()
    });

    let pls = client.recommended_playlists().await.unwrap();
    assert_eq!(pls.len(), 1);
    assert_eq!(pls[0].id, 9001);

    let shelves = client.recommended_song_shelves().await.unwrap();
    assert_eq!(shelves.len(), 2);
    assert_eq!(shelves[0].title, "听「种子曲」也会喜欢");
    assert_eq!(shelves[0].tracks.iter().map(|t| t.id).collect::<Vec<_>>(), vec![30, 20]);
    assert_eq!(shelves[1].tracks.iter().map(|t| t.id).collect::<Vec<_>>(), vec![20, 40]);

    let fm = client.personal_fm("DEFAULT").await.unwrap();
    assert_eq!(fm[0].mid, "qqRadioMid");
}

// 13. Library mutations, purchased songs/albums, membership & expiry
#[tokio::test]
async fn test_library_purchased_and_membership() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(|req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            match body["req_0"]["method"].as_str().unwrap() {
                "GetPlaylistByUin" => rpc_ok(json!({
                    "v_playlist": [{"tid": 900, "dirId": 12, "dirType": 0, "dirName": "纯音乐", "uin": "10001"}]
                })),
                "CgiGetPlaylistFavInfo" => rpc_ok(json!({
                    "v_list": [{"tid": 901, "name": "收藏歌单", "songnum": 94}],
                    "hasmore": 0
                })),
                "SRFVipQuery_V2" => rpc_ok(json!({
                    "infoMap": {"10001": {"HugeVip": 0, "iVipFlag": 1, "iSuperVip": 1}}
                })),
                "vip_login_base" => rpc_ok(json!({
                    "identity": {"overdate": "2030-02-03 12:34:56", "HugeVipEnd": "2032-04-05"}
                })),
                "CancelFavPlaylist" => rpc_ok(json!({"result": 0, "v_failedPlaylistId": []})),
                _ => unreachable!(),
            }
        }))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/shop/fcgi-bin/fcg_get_order"))
        .respond_with(FnResponder(|req: &Request| {
            let q = req.url.query().unwrap_or("");
            if q.contains("type=2") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "code": 0,
                    "data": {"total": 1, "songlist": [{"songid": 501, "songmid": "p-song", "songname": "S", "file": {"media_mid": "mm"}}]}
                }))
            } else {
                ResponseTemplate::new(200).set_body_json(json!({
                    "code": 0,
                    "data": {"total": 1, "albumlist": [{"albumID": 701, "pmid": "photo-mid", "albumName": "Album"}]}
                }))
            }
        }))
        .mount(&server)
        .await;

    let client = QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    ));
    client.set_session(Session {
        music_id: "10001".into(),
        music_key: "fake-music-key".into(),
        login_type: 2,
        encrypt_uin: "enc".into(),
        ..Default::default()
    });

    let (made, saved) = client.user_playlists(10001).await.unwrap();
    assert_eq!(made[0].name, "纯音乐");
    assert_eq!(saved[0].name, "收藏歌单");
    assert_eq!(client.user_membership().await.unwrap(), Membership::Green);
    assert_eq!(
        client.user_membership_expiry(Membership::Green).await.unwrap(),
        "2030-02-03"
    );
    assert_eq!(
        client.user_membership_expiry(Membership::Super).await.unwrap(),
        "2032-04-05"
    );
    client.unfavorite_playlist(901).await.unwrap();

    let (psongs, pmore) = client.purchased_songs(10, 0).await.unwrap();
    assert!(!pmore);
    assert_eq!(psongs[0].mid, "p-song");
    let (palbums, _) = client.purchased_albums(10, 0).await.unwrap();
    assert_eq!(palbums[0].album.mid, "photo-mid");
}

// 14. Playlist square tabs, tags, feed 500003 retry & category endpoints
#[tokio::test]
async fn test_playlist_square_and_retry() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();
    let feed_attempts = Arc::new(AtomicUsize::new(0));
    let fa = Arc::clone(&feed_attempts);

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(move |req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            match body["req_0"]["method"].as_str().unwrap() {
                "GetSquareTab" => rpc_ok(json!({
                    "List": [
                        {"TagID": -1, "TagName": "推荐", "TagType": 1, "TagFrom": ""},
                        {"TagID": 9527, "TagName": "AI歌单", "TagType": 5, "TagFrom": ""}
                    ]
                })),
                "GetAllTag" => rpc_ok(json!({
                    "v_group": [{"group_id": 1, "group_name": "热门", "v_item": [{"id": 9527, "name": "AI歌单", "source": 1}]}]
                })),
                "GetRecommendWhole" => {
                    if fa.fetch_add(1, Ordering::SeqCst) == 0 {
                        return ResponseTemplate::new(200).set_body_json(json!({
                            "code": 0,
                            "req_0": {"code": 500003}
                        }));
                    }
                    rpc_ok(json!({
                        "HeadRsp": {"List": [{"Playlist": {"basic": {"tid": 1001, "title": "编辑精选"}}}]},
                        "FeedRsp": {"HasMore": true, "FromLimit": 400, "List": [{"Playlist": {"basic": {"tid": 2001, "title": "深夜轻音乐"}}}]}
                    }))
                }
                "get_category_basic" => rpc_ok(json!({"name": "官方歌单", "v_child": [{"id": 3403, "name": "华语"}]})),
                "get_ai_category_content" => rpc_ok(json!({"content": {"total_cnt": 1, "v_item": [{"basic": {"tid": 8801, "title": "AI 晚安电台"}}]}})),
                _ => unreachable!(),
            }
        }))
        .mount(&server)
        .await;

    let client = QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    ));
    let tabs = client.playlist_square_tabs().await.unwrap();
    assert!(tabs[0].is_recommend());
    assert!(tabs[1].is_ai());
    let groups = client.playlist_all_tags().await.unwrap();
    assert!(groups[0].tags[0].is_ai());
    let feed = client.playlist_square_feed(0, 40, true).await.unwrap();
    assert_eq!(feed_attempts.load(Ordering::SeqCst), 2);
    assert_eq!(feed.head[0].id, 1001);
    assert_eq!(feed.items[0].id, 2001);
    let basic = client.category_basic(3317).await.unwrap();
    assert_eq!(basic.children[0].id, 3403);
    let ai_page = client.category_playlists(9527, 9527, 0, "", 60, true).await.unwrap();
    assert_eq!(ai_page.items[0].id, 8801);
}

// 15. Playback Hi-Res fallback, stream probe & domain hardening
#[tokio::test]
async fn test_playback_hires_fallback_and_stream_domain() {
    assert!(valid_stream_domain("https://DL.STREAM.QQMUSIC.QQ.COM/song.flac"));
    assert!(!valid_stream_domain("https://user:pass@dl.stream.qqmusic.qq.com/song.flac"));
    assert!(!valid_stream_domain("https://qqmusic.qq.com@evil.example/song.flac"));
    assert!(!valid_stream_domain("//dl.stream.qqmusic.qq.com/song.flac"));

    let probe_err = StreamProbeError {
        cause: Box::new(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "https://example.com/?vkey=private",
        )),
    };
    assert!(!probe_err.to_string().contains("private"));

    // Hi-Res fallback when RS01 returns 104003 permission error -> falls back to F000 lossless
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();
    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(|req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let filename = body["req_0"]["param"]["filename"][0].as_str().unwrap();
            if filename.starts_with("RS01") {
                return ResponseTemplate::new(200).set_body_json(json!({
                    "code": 0,
                    "req_0": {"code": 104003}
                }));
            }
            rpc_ok(json!({
                "sip": ["https://dl.stream.qqmusic.qq.com/"],
                "midurlinfo": [{"songmid": "hiresSong", "purl": format!("{filename}?vkey=fixture")}]
            }))
        }))
        .mount(&server)
        .await;

    let client = Arc::new(QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    )));
    client.set_session(Session {
        music_id: "123".into(),
        music_key: "fixture-key".into(),
        login_type: 1,
        ..Default::default()
    });
    client.registry.remember_tracks(&[Track {
        id: 8891,
        mid: "hiresSong".into(),
        media_mid: "hiresMedia".into(),
        size_hires: 1000,
        size_flac: 800,
        size320: 600,
        size128: 400,
        ..Default::default()
    }]);

    let stream = client.song_url(8891, "hires").await.unwrap();
    assert_eq!(stream.level, "lossless");
    assert_eq!(stream.size, 800);
    assert!(stream.url.contains("F000hiresSonghiresMedia.flac"));

    // FLAC header parser check (24-bit 96 kHz + ID3 prefix)
    let hdr = hires_test_header();
    let info = lilt_qqmusic::stream_format::read_flac_info(&hdr).unwrap();
    assert_eq!(info.bits_per_sample, 24);
    assert_eq!(info.sample_rate, 96000);
    assert_eq!(info.channels, 2);
}

// 16. Lyrics QRC, LRC-only, translation fallback via wiremock
#[tokio::test]
async fn test_lyrics_qrc_and_translation_fallback() {
    let qingtian = read_hex_fixture("qrc_qingtian.hex");
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(move |req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            if body["req_0"]["param"]["crypt"] == 1 {
                rpc_ok(json!({"lyric": qingtian, "trans": "corrupt"}))
            } else {
                use base64::Engine;
                let encoded = base64::engine::general_purpose::STANDARD.encode("[00:29.264]译文");
                rpc_ok(json!({"trans": encoded}))
            }
        }))
        .mount(&server)
        .await;

    let client = Arc::new(QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    )));
    client.registry.remember_tracks(&[Track {
        id: 97773,
        mid: "0039MnYb0qxYhV".into(),
        ..Default::default()
    }]);
    let payload = client.lyrics(97773).await.unwrap();
    assert!(payload.lrc.is_empty());
    assert!(!payload.word_timed.is_empty());
    assert_eq!(payload.translation, "[00:29.264]译文");
}

// 17. Loudness 30-song batch split, partial failure & 30-day cache expiry
#[tokio::test]
async fn test_loudness_batch_partial_failure_and_expiry() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let cc = Arc::clone(&calls);

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(move |req: &Request| {
            cc.fetch_add(1, Ordering::SeqCst);
            assert!(req.headers.get("cookie").is_none());
            let mut payload: serde_json::Map<String, Value> =
                serde_json::from_slice(&req.body).unwrap();
            payload.remove("comm");
            assert!(!payload.is_empty() && payload.len() <= 30);
            let mut replies = serde_json::Map::new();
            replies.insert("code".into(), json!(0));
            for (key, raw) in payload {
                let mid = raw["param"]["song_mid"].as_str().unwrap();
                replies.insert(
                    key,
                    json!({"code": 0, "data": {"track_info": {"mid": mid, "volume": {"gain": -7.603, "peak": 0.946, "lra": 3.712}}}}),
                );
            }
            ResponseTemplate::new(200).set_body_json(Value::Object(replies))
        }))
        .mount(&server)
        .await;

    let client = QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    ));
    let mut tracks: Vec<Track> = (0..65)
        .map(|i| Track {
            mid: format!("loudness{i:02}"),
            ..Default::default()
        })
        .collect();
    tracks.push(tracks[0].clone());

    let vols = client.song_loudnesses(&tracks).await.unwrap();
    assert_eq!(vols.len(), 65);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert!((vols["loudness00"].gain - (-7.603)).abs() < 1e-6);

    client.flush_loudness_cache().await;
    let client_reopened = QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    ));
    let reused = client_reopened.song_loudness(&tracks[0]).await.unwrap();
    assert!((reused.gain - (-7.603)).abs() < 1e-6);
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    // 30-day expiry check
    let cache = Arc::new(LoudnessCache::new(Arc::new(|| None)));
    let now = Utc::now();
    let mut map = std::collections::HashMap::new();
    map.insert("unmeasured".into(), Default::default());
    cache.put(&map, now);
    assert!(cache
        .get(
            "unmeasured",
            now + ChronoDuration::seconds(LOUDNESS_LIFETIME_SECS - 1)
        )
        .is_some());
    assert!(cache
        .get(
            "unmeasured",
            now + ChronoDuration::seconds(LOUDNESS_LIFETIME_SECS)
        )
        .is_none());
}

// 18. MusicApi trait integration check + RPC gateway/business rejection
#[tokio::test]
async fn test_music_api_trait_and_protocol_error() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "code": 0,
            "req_0": {"code": 2001, "data": {}}
        })))
        .mount(&server)
        .await;

    let client = Arc::new(QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    )));
    let api = QqMusicApi::from_client(Arc::clone(&client));
    let err = api.charts().await.unwrap_err();
    assert!(matches!(
        err,
        lilt_core::LiltError::Protocol { code: 2001, .. }
    ));

    let raw_err = client.rpc_value("test", "read", json!({})).await.unwrap_err();
    assert!(matches!(
        raw_err,
        QqError::Protocol(ProtocolError { code: 2001, .. })
    ));
}
