use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use lilt_core::{
    AlbumProfile, ArtistProfile, CategoryGroup, CategoryInfo, CategoryPlaylistsPage, ChartLine,
    Comment, CommentUser, CommentsPage, Playlist, SongShelf, SquareFeedPage, SquareTab, Track,
    User,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::client::{CommentCursor, QqMusicClient};
use crate::error::{ProtocolError, QqError};
use crate::models::{
    album_company, artist_cover, number, obj, objects, parse_album, parse_artist, parse_date_ms,
    parse_track, text,
};
use crate::playlist_paging::{prefetch_playlist_pages, PageFetchFn, PlaylistPage, PLAYLIST_PAGE_SIZE};

pub const CHART_ID_BASE: i64 = 1i64 << 60;
const SONG_CHART_TYPE: i64 = 10005;
pub const FM_DEFAULT: &str = "DEFAULT";

impl QqMusicClient {
    pub fn convert_tracks(&self, entries: &[&Map<String, Value>]) -> Vec<Track> {
        let mut tracks = Vec::with_capacity(entries.len());
        for &o in entries {
            let t = parse_track(o);
            if t.id > 0 && !t.mid.is_empty() {
                tracks.push(t);
            }
        }
        if !tracks.is_empty() {
            self.registry.remember_tracks(&tracks);
        }
        tracks
    }

    pub fn convert_track(&self, o: &Map<String, Value>) -> Track {
        let t = parse_track(o);
        self.registry.remember_tracks(std::slice::from_ref(&t));
        t
    }

    pub async fn featured_playlists(&self, limit: usize) -> Result<Vec<Playlist>, QqError> {
        let val = self
            .rpc_value(
                "music.playlist.PlaylistSquare",
                "GetRecommendFeed",
                json!({"From": 0, "Size": limit.clamp(1, 60)}),
            )
            .await?;
        let data = val.as_object().ok_or_else(|| {
            QqError::Message("qqmusic: malformed featured playlists".into())
        })?;
        let mut out = Vec::new();
        for entry in objects(data, &["List"]) {
            let Some(basic) = obj(entry.get("Playlist")).and_then(|p| obj(p.get("basic"))) else {
                continue;
            };
            let id = number(basic, &["tid"]);
            if id <= 0 {
                continue;
            }
            let mut p = Playlist {
                id,
                name: text(basic, &["title"]),
                description: text(basic, &["desc"]),
                track_count: number(basic, &["song_cnt"]) as i32,
                play_count: number(basic, &["play_cnt"]) as f64,
                ..Default::default()
            };
            if let Some(cover) = obj(basic.get("cover")) {
                p.cover_url = text(
                    cover,
                    &["default_url", "big_url", "medium_url", "small_url"],
                );
            }
            if let Some(creator) = obj(basic.get("creator")) {
                p.creator.nickname = text(creator, &["nick"]);
            }
            out.push(p);
        }
        Ok(out)
    }

    pub async fn charts(&self) -> Result<Vec<Playlist>, QqError> {
        let mut comm = Map::new();
        comm.insert("ct".into(), Value::from(24));
        comm.insert("cv".into(), Value::from(0));
        let val = self
            .rpc_with_comm(
                "musicToplist.ToplistInfoServer",
                "GetAll",
                json!({}),
                Some(comm),
                None,
            )
            .await?;
        let data = val
            .as_object()
            .ok_or_else(|| QqError::Message("qqmusic: malformed charts response".into()))?;
        let mut out = Vec::new();
        for group in objects(data, &["group"]) {
            for entry in objects(group, &["toplist"]) {
                let id = number(entry, &["topId"]);
                if id <= 0 || number(entry, &["recType"]) != SONG_CHART_TYPE {
                    continue;
                }
                let mut p = Playlist {
                    id: CHART_ID_BASE + id,
                    name: text(entry, &["title"]),
                    cover_url: text(entry, &["headPicUrl", "frontPicUrl", "musichallPicUrl"]),
                    description: text(entry, &["intro"]),
                    track_count: number(entry, &["totalNum"]) as i32,
                    play_count: number(entry, &["listenNum"]) as f64,
                    update_freq: text(entry, &["updateTime"]),
                    ..Default::default()
                };
                for song in objects(entry, &["song"]) {
                    p.preview.push(ChartLine {
                        first: text(song, &["title"]),
                        second: text(song, &["singerName"]),
                    });
                }
                out.push(p);
            }
        }
        Ok(out)
    }

    pub async fn playlist_detail(self: &Arc<Self>, id: i64) -> Result<Playlist, QqError> {
        if id >= CHART_ID_BASE {
            let mut comm = Map::new();
            comm.insert("ct".into(), Value::from(24));
            comm.insert("cv".into(), Value::from(0));
            let val = self
                .rpc_with_comm(
                    "musicToplist.ToplistInfoServer",
                    "GetDetail",
                    json!({"topid": id - CHART_ID_BASE, "offset": 0, "num": 100, "period": ""}),
                    Some(comm),
                    None,
                )
                .await?;
            let data = val
                .as_object()
                .ok_or_else(|| QqError::Message("qqmusic: malformed chart detail".into()))?;
            let info = obj(data.get("data"))
                .ok_or_else(|| QqError::Message("qqmusic: missing chart info".into()))?;
            if number(info, &["recType"]) != SONG_CHART_TYPE {
                return Err(QqError::Unsupported);
            }
            let tracks = self.convert_tracks(&objects(data, &["songInfoList"]));
            if tracks.is_empty() {
                return Err(QqError::Message(format!(
                    "qqmusic: chart {} has no songs",
                    id - CHART_ID_BASE
                )));
            }
            return Ok(Playlist {
                id,
                name: text(info, &["title"]),
                cover_url: text(info, &["headPicUrl", "frontPicUrl"]),
                description: text(info, &["intro"]),
                track_count: number(info, &["totalNum"]) as i32,
                update_freq: text(info, &["updateTime"]),
                tracks,
                ..Default::default()
            });
        }

        let s = self.session_snapshot();
        if self
            .registry
            .is_owned_playlist(id, &s.music_id, &s.music_key, &s.encrypt_uin)
        {
            return self.owned_playlist(id).await;
        }

        let id_str = id.to_string();
        let data = match self
            .cgi(
                "/qzone/fcg-bin/fcg_ucc_getcdinfo_byids_cp.fcg",
                &[
                    ("disstid", &id_str),
                    ("type", "1"),
                    ("json", "1"),
                    ("utf8", "1"),
                    ("onlysong", "0"),
                    ("new_format", "1"),
                ],
            )
            .await
        {
            Ok(d) => d,
            Err(QqError::Protocol(ref proto))
                if proto.code == 10 && !self.session_snapshot().music_key.is_empty() =>
            {
                return self.authenticated_playlist(id).await;
            }
            Err(e) => return Err(e),
        };

        let entries = objects(&data, &["cdlist"]);
        if entries.is_empty() {
            let s = self.session_snapshot();
            if !s.music_key.is_empty() && !s.encrypt_uin.is_empty() {
                return self.owned_playlist(id).await;
            }
            return Err(QqError::Message(format!("qqmusic: playlist {id} not found")));
        }
        let info = entries[0];
        let mut p = Playlist {
            id,
            name: text(info, &["dissname", "title"]),
            cover_url: text(info, &["logo", "picurl"]),
            description: text(info, &["desc"]),
            track_count: number(info, &["total_song_num", "songnum"]) as i32,
            play_count: number(info, &["visitnum", "listennum"]) as f64,
            tracks: self.convert_tracks(&objects(info, &["songlist"])),
            ..Default::default()
        };
        p.creator.nickname = text(info, &["nickname", "nick"]);
        p.creator.user_id = number(info, &["uin"]);
        if p.tracks.is_empty() && p.track_count > 0 {
            let s = self.session_snapshot();
            if !s.music_key.is_empty() && !s.encrypt_uin.is_empty() {
                return self.owned_playlist(id).await;
            }
        }
        if p.track_count == 0 {
            p.track_count = p.tracks.len() as i32;
        }
        Ok(p)
    }

    pub async fn owned_playlist(self: &Arc<Self>, id: i64) -> Result<Playlist, QqError> {
        let s = self.session_snapshot();
        let p_meta = Arc::new(parking_lot::Mutex::new(Playlist {
            id,
            ..Default::default()
        }));
        let this = Arc::clone(self);
        let enc_uin = s.encrypt_uin.clone();
        let meta_ref = Arc::clone(&p_meta);

        let fetch_page: PageFetchFn<Track> = Arc::new(move |begin: usize| {
            let this = Arc::clone(&this);
            let enc_uin = enc_uin.clone();
            let meta_ref = Arc::clone(&meta_ref);
            Box::pin(async move {
                let val = this
                    .rpc_with_comm(
                        "music.srfDissInfo.DissInfo",
                        "CgiGetDiss",
                        json!({
                            "disstid": id,
                            "dirid": 0,
                            "tag": true,
                            "song_begin": begin,
                            "song_num": PLAYLIST_PAGE_SIZE,
                            "userinfo": true,
                            "orderlist": true,
                            "enc_host_uin": enc_uin,
                        }),
                        None,
                        None,
                    )
                    .await?;
                let data = val.as_object().ok_or_else(|| {
                    QqError::Message("qqmusic: invalid playlist payload".into())
                })?;
                let entries =
                    playlist_song_entries(data, "music.srfDissInfo.DissInfo", "CgiGetDiss")?;
                if begin == 0 {
                    if let Some(dirinfo) = obj(data.get("dirinfo")) {
                        set_playlist_info(&mut meta_ref.lock(), dirinfo);
                    }
                }
                let raw_count = entries.len();
                let items = this.convert_tracks(&entries);
                Ok(PlaylistPage {
                    items,
                    raw_count,
                    total: number(data, &["total_song_num"]),
                    more: playlist_has_more(data),
                    has_more_present: data.get("hasmore").is_some(),
                })
            })
        });

        let first = fetch_page(0).await?;
        let total = first.total as usize;
        let mut tracks = Vec::with_capacity(if total <= 10_000 { total.max(first.items.len()) } else { first.items.len() });
        tracks.extend(first.items.iter().cloned());

        let ends_playlist = |page: &PlaylistPage<Track>| {
            page.raw_count == 0
                || (!page.more && (page.raw_count < PLAYLIST_PAGE_SIZE || page.has_more_present))
        };

        let mut offset = first.raw_count;
        let mut done = ends_playlist(&first) || (total > 0 && offset >= total);
        let mut next_page = 1usize;

        if !done && first.raw_count == PLAYLIST_PAGE_SIZE && total > PLAYLIST_PAGE_SIZE {
            let pages = ((total - 1) / PLAYLIST_PAGE_SIZE).min(99);
            for res in prefetch_playlist_pages(pages, Arc::clone(&fetch_page)).await {
                let page = res?;
                next_page += 1;
                tracks.extend(page.items.iter().cloned());
                offset += page.raw_count;
                done = ends_playlist(&page) || (total > 0 && offset >= total);
                if done || page.raw_count < PLAYLIST_PAGE_SIZE {
                    break;
                }
            }
        }

        for _ in next_page..100 {
            if done {
                break;
            }
            let next = fetch_page(offset).await?;
            tracks.extend(next.items.iter().cloned());
            offset += next.raw_count;
            done = ends_playlist(&next) || (total > 0 && offset >= total);
        }

        let mut p = p_meta.lock().clone();
        p.track_count = if total > 0 { total as i32 } else { tracks.len() as i32 };
        p.tracks = tracks;
        Ok(p)
    }

    pub async fn authenticated_playlist(&self, id: i64) -> Result<Playlist, QqError> {
        let mut p = Playlist {
            id,
            ..Default::default()
        };
        let mut tracks: Vec<Track> = Vec::new();
        let mut total = 0i32;

        for page in 0..10 {
            let val = self
                .rpc_value(
                    "music.srfDissInfo.aiDissInfo",
                    "uniform_get_Dissinfo",
                    json!({
                        "disstid": id,
                        "userinfo": 1,
                        "tag": 1,
                        "orderlist": 1,
                        "song_begin": tracks.len(),
                        "song_num": 1000,
                        "onlysonglist": 0,
                        "enc_host_uin": "",
                    }),
                )
                .await?;
            let data = val.as_object().ok_or_else(|| {
                QqError::Message("qqmusic: invalid playlist payload".into())
            })?;
            let entries = playlist_song_entries(
                data,
                "music.srfDissInfo.aiDissInfo",
                "uniform_get_Dissinfo",
            )?;
            if page == 0 {
                if let Some(dirinfo) = obj(data.get("dirinfo")) {
                    set_playlist_info(&mut p, dirinfo);
                }
                total = number(data, &["total_song_num"]) as i32;
            }
            let next = self.convert_tracks(&entries);
            if next.is_empty() {
                break;
            }
            if !tracks.is_empty() && next[0].id == tracks[0].id {
                break;
            }
            tracks.extend(next);
            if !playlist_has_more(data) || (total > 0 && tracks.len() >= total as usize) {
                break;
            }
        }
        p.track_count = if total > 0 { total } else { tracks.len() as i32 };
        p.tracks = tracks;
        Ok(p)
    }

    pub async fn song_details(self: &Arc<Self>, ids: &[i64]) -> Result<Vec<Track>, QqError> {
        let mut out = Vec::with_capacity(ids.len());
        for &id in ids {
            out.push(self.song_detail(id).await?);
        }
        Ok(out)
    }

    pub async fn song_detail(self: &Arc<Self>, id: i64) -> Result<Track, QqError> {
        let session = self.active_session().await?;
        let numeric_id = id.to_string();
        let key = format!("{}:{}:{}", session.login_type, session.music_id, numeric_id);
        let this = Arc::clone(self);
        self.song_detail_requests
            .do_with(key, move || async move {
                let mid = this
                    .registry
                    .known_track(id)
                    .map(|t| t.mid)
                    .unwrap_or_default();
                let param = json!({"song_type": 0, "song_mid": mid, "song_id": numeric_id});
                let val = this
                    .rpc_with_session(
                        &session,
                        "music.pf_song_detail_svr",
                        "get_song_detail_yqq",
                        param,
                        None,
                        None,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                let track_info = val
                    .get("track_info")
                    .and_then(|v| v.as_object())
                    .ok_or_else(|| format!("qqmusic: song {id} not found"))?;
                let track = this.convert_track(track_info);
                if track.id <= 0 || track.mid.is_empty() {
                    return Err(format!("qqmusic: song {id} not found"));
                }
                if let Some(vol) = track.volume {
                    let mut m = HashMap::new();
                    m.insert(track.mid.clone(), vol);
                    this.loudness_cache.put(&m, this.now_utc());
                }
                Ok(track)
            })
            .await
            .map_err(QqError::Message)
    }

    async fn artist_songs(
        &self,
        id: i64,
        sort: i32,
        limit: usize,
    ) -> Result<(Map<String, Value>, Vec<Track>), QqError> {
        let mid = self.registry.artist_mid(id);
        if mid.is_empty() {
            return Err(QqError::Message(format!(
                "qqmusic: artist MID missing for {id}"
            )));
        }
        let val = self
            .rpc_value(
                "music.web_singer_info_svr",
                "get_singer_detail_info",
                json!({"sort": sort, "singermid": mid, "sin": 0, "num": limit}),
            )
            .await?;
        let data = val
            .as_object()
            .cloned()
            .ok_or_else(|| QqError::Message("qqmusic: malformed artist response".into()))?;
        let tracks = self.convert_tracks(&objects(&data, &["songlist"]));
        Ok((data, tracks))
    }

    pub async fn artist_detail(&self, id: i64) -> Result<ArtistProfile, QqError> {
        let (data, songs) = self.artist_songs(id, 5, 50).await?;
        let mut a = obj(data.get("singer_info"))
            .map(parse_artist)
            .unwrap_or_default();
        self.registry.put_artist(a.clone());
        if a.id == 0 {
            a = self.registry.known_artist(id).unwrap_or_default();
        }
        let cover = artist_cover(&a.mid);
        let brief = obj(data.get("singer_info"))
            .map(|info| text(info, &["desc", "description"]))
            .unwrap_or_default();
        Ok(ArtistProfile {
            artist: a,
            avatar: cover.clone(),
            pic_url: cover,
            brief_desc: brief,
            music_size: number(&data, &["total_song"]) as i32,
            album_size: number(&data, &["total_album"]) as i32,
            songs,
            ..Default::default()
        })
    }

    pub async fn artist_latest_songs(&self, id: i64, limit: usize) -> Result<Vec<Track>, QqError> {
        let (_, tracks) = self.artist_songs(id, 2, limit).await?;
        Ok(tracks)
    }

    pub async fn album_detail(&self, id: i64) -> Result<AlbumProfile, QqError> {
        let mid = self.registry.album_mid(id);
        let id_str = id.to_string();
        let params: Vec<(&str, &str)> = if !mid.is_empty() {
            vec![("albummid", &mid)]
        } else {
            vec![("albumid", &id_str)]
        };
        let body = self
            .cgi("/v8/fcg-bin/fcg_v8_album_info_cp.fcg", &params)
            .await?;
        let data = obj(body.get("data"))
            .ok_or_else(|| QqError::Message("qqmusic: missing album data".into()))?;
        let mut a = parse_album(data);
        if a.id == 0 {
            a.id = id;
        }
        self.registry.put_album(a.clone());
        let songs = self.convert_tracks(&objects(data, &["list", "songlist"]));
        let mut size = number(data, &["total", "songnum"]) as i32;
        if size == 0 {
            size = songs.len() as i32;
        }
        let mut artists = Vec::new();
        for s in objects(data, &["singer"]) {
            let art = parse_artist(s);
            self.registry.put_artist(art.clone());
            artists.push(art);
        }
        if artists.is_empty() && !songs.is_empty() {
            artists = songs[0].artists.clone();
        }
        let publish_time = parse_date_ms(&text(data, &["aDate", "time_public"]));
        Ok(AlbumProfile {
            album: a,
            artists,
            publish_time,
            size,
            description: text(data, &["desc"]),
            company: album_company(data),
            songs,
        })
    }

    pub async fn artist_albums(
        &self,
        id: i64,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<AlbumProfile>, bool), QqError> {
        let mut comm = Map::new();
        comm.insert("ct".into(), Value::from(24));
        comm.insert("cv".into(), Value::from(0));
        let val = self
            .rpc_with_comm(
                "music.musichallAlbum.AlbumListServer",
                "GetAlbumList",
                json!({
                    "sort": 5,
                    "singermid": self.registry.artist_mid(id),
                    "begin": offset,
                    "num": limit,
                }),
                Some(comm),
                None,
            )
            .await?;
        let data = val
            .as_object()
            .ok_or_else(|| QqError::Message("qqmusic: malformed artist albums".into()))?;
        let entries = objects(data, &["albumList", "albumlist"]);
        let mut out = Vec::with_capacity(entries.len());
        for o in entries {
            let album = parse_album(o);
            self.registry.put_album(album.clone());
            let publish_time = parse_date_ms(&text(o, &["pub_time", "time_public", "publishDate"]));
            out.push(AlbumProfile {
                album,
                size: number(o, &["song_count", "songnum", "totalNum"]) as i32,
                publish_time,
                ..Default::default()
            });
        }
        let total = number(data, &["total"]).max(0) as usize;
        let more = offset + out.len() < total;
        Ok((out, more))
    }

    pub async fn recommended_playlists(&self) -> Result<Vec<Playlist>, QqError> {
        let s = self.signed_session().await?;
        let mut comm = Map::new();
        comm.insert("ct".into(), Value::from(20));
        comm.insert("cv".into(), Value::from(13020008));
        comm.insert("qq".into(), Value::from(s.music_id.as_str()));
        comm.insert("authst".into(), Value::from(s.music_key.as_str()));
        comm.insert("tmeLoginType".into(), Value::from(s.login_type));

        const MODULE: &str = "music.recommend.RecommendFeed";
        const METHOD: &str = "get_recommend_feed";
        let val = self
            .rpc_with_comm(
                MODULE,
                METHOD,
                json!({"direction": 0, "page": 1, "s_num": 0, "v_cache": []}),
                Some(comm),
                None,
            )
            .await?;

        #[derive(Deserialize)]
        struct Card {
            #[serde(default)]
            id: String,
            #[serde(rename = "type", default)]
            kind: i32,
            #[serde(default)]
            subtype: i32,
            #[serde(default)]
            jumptype: i32,
            #[serde(default)]
            title: String,
            #[serde(default)]
            cover: String,
            #[serde(default)]
            cnt: i64,
        }
        #[derive(Deserialize)]
        struct Niche {
            #[serde(default)]
            v_card: Vec<Card>,
        }
        #[derive(Deserialize)]
        struct Shelf {
            #[serde(default)]
            v_niche: Vec<Niche>,
        }
        #[derive(Deserialize)]
        struct FeedData {
            retcode: Option<i64>,
            v_shelf: Option<Vec<Shelf>>,
        }

        let data: FeedData = serde_json::from_value(val)?;
        let Some(retcode) = data.retcode else {
            return Err(QqError::Message("qqmusic: missing home feed status".into()));
        };
        if retcode != 0 {
            return Err(QqError::Protocol(ProtocolError {
                global_code: 0,
                code: retcode,
                module: MODULE.into(),
                method: METHOD.into(),
            }));
        }
        let Some(shelves) = data.v_shelf else {
            return Err(QqError::Message("qqmusic: missing home feed shelves".into()));
        };
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for shelf in shelves {
            for niche in shelf.v_niche {
                for card in niche.v_card {
                    if card.kind != 500 || card.subtype != 0 || card.jumptype != 10014 {
                        continue;
                    }
                    let Ok(id) = card.id.parse::<i64>() else {
                        continue;
                    };
                    if id <= 0 || !seen.insert(id) {
                        continue;
                    }
                    out.push(Playlist {
                        id,
                        name: card.title,
                        cover_url: card.cover,
                        play_count: card.cnt as f64,
                        ..Default::default()
                    });
                }
            }
        }
        Ok(out)
    }

    pub async fn recommended_song_shelves(&self) -> Result<Vec<SongShelf>, QqError> {
        let s = self.signed_session().await?;
        let mut comm = Map::new();
        comm.insert("format".into(), Value::from("json"));
        comm.insert("ct".into(), Value::from(20));
        comm.insert("cv".into(), Value::from(2276));
        comm.insert("platform".into(), Value::from("wk_v17"));
        comm.insert("inCharset".into(), Value::from("utf-8"));
        comm.insert("outCharset".into(), Value::from("utf-8"));
        comm.insert("notice".into(), Value::from(0));
        comm.insert("needNewCode".into(), Value::from(1));
        comm.insert("uin".into(), Value::from(s.music_id.as_str()));
        comm.insert("qq".into(), Value::from(s.music_id.as_str()));
        comm.insert("authst".into(), Value::from(s.music_key.as_str()));
        comm.insert("tmeLoginType".into(), Value::from(s.login_type));
        comm.insert("g_tk".into(), Value::from(0));
        comm.insert("g_tk_new_20200303".into(), Value::from(0));

        let feed = self.song_feed_shelves(&comm).await?;
        let mut shelves: Vec<SongShelf> = Vec::new();
        let mut shelf_ids: Vec<Vec<i64>> = Vec::new();
        let mut ids: Vec<i64> = Vec::new();
        let mut seen = HashSet::new();

        for shelf in feed {
            if shelf.id != 207 {
                continue;
            }
            let ordered = shelf.song_ids();
            if ordered.is_empty() {
                continue;
            }
            let mut title = if shelf.title_template.is_empty() {
                shelf.title_content.clone()
            } else {
                shelf
                    .title_template
                    .replace("{String}", &shelf.title_content)
            };
            title = title.replace('\u{2062}', "").trim().to_string();
            if title.is_empty() {
                title = "为你推荐的歌曲".to_string();
            }
            shelves.push(SongShelf {
                title,
                tracks: Vec::new(),
            });
            for &id in &ordered {
                if seen.insert(id) {
                    ids.push(id);
                }
            }
            shelf_ids.push(ordered);
        }

        if ids.is_empty() {
            return Ok(Vec::new());
        }

        let tracks = self.song_feed_tracks(&ids, &comm).await?;
        let by_id: HashMap<i64, Track> = tracks.into_iter().map(|t| (t.id, t)).collect();
        let mut out = Vec::with_capacity(shelves.len());
        for (i, mut shelf) in shelves.into_iter().enumerate() {
            for &id in &shelf_ids[i] {
                if let Some(t) = by_id.get(&id) {
                    shelf.tracks.push(t.clone());
                }
            }
            if !shelf.tracks.is_empty() {
                out.push(shelf);
            }
        }
        if out.is_empty() {
            return Err(QqError::Message(
                "qqmusic: song feed returned no song details".into(),
            ));
        }
        Ok(out)
    }

    async fn song_feed_shelves(
        &self,
        comm: &Map<String, Value>,
    ) -> Result<Vec<SongFeedShelf>, QqError> {
        const SHELF_LIMIT: usize = 3;
        const MAX_FEED_PAGES: usize = 20;
        let mut shelves = Vec::new();
        let mut groups = 0usize;

        for page in 1..=MAX_FEED_PAGES {
            let batch = match self.read_song_feed_batch(comm, page, shelves.len()).await {
                Ok(b) => b,
                Err(e) => {
                    if groups == 0 {
                        return Err(e);
                    }
                    break;
                }
            };
            let batch_shelves = batch.v_shelf.unwrap_or_default();
            let empty = batch_shelves.is_empty();
            for s in &batch_shelves {
                if s.id == 207 && !s.song_ids().is_empty() {
                    groups += 1;
                }
            }
            shelves.extend(batch_shelves);
            if empty || batch.load_mark != Some(0) || groups >= SHELF_LIMIT {
                break;
            }
        }
        Ok(shelves)
    }

    async fn read_song_feed_batch(
        &self,
        comm: &Map<String, Value>,
        page: usize,
        shelf_count: usize,
    ) -> Result<SongFeedBatch, QqError> {
        const MODULE: &str = "music.recommend.RecommendFeed";
        const METHOD: &str = "get_recommend_feed";
        let direction = if page == 1 { 0 } else { 1 };
        let val = self
            .rpc_with_comm(
                MODULE,
                METHOD,
                json!({
                    "direction": direction,
                    "page": page,
                    "s_num": shelf_count,
                    "v_cache": [],
                    "v_uniq": [],
                }),
                Some(comm.clone()),
                None,
            )
            .await?;
        let data: SongFeedBatch = serde_json::from_value(val)?;
        let Some(retcode) = data.retcode else {
            return Err(QqError::Message("qqmusic: missing song feed status".into()));
        };
        if retcode != 0 {
            return Err(QqError::Protocol(ProtocolError {
                global_code: 0,
                code: retcode,
                module: MODULE.into(),
                method: METHOD.into(),
            }));
        }
        if data.v_shelf.is_none() {
            return Err(QqError::Message("qqmusic: missing song feed shelves".into()));
        }
        Ok(data)
    }

    async fn song_feed_tracks(
        &self,
        ids: &[i64],
        comm: &Map<String, Value>,
    ) -> Result<Vec<Track>, QqError> {
        let types = vec![0i32; ids.len()];
        let val = self
            .rpc_with_comm(
                "music.trackInfo.UniformRuleCtrl",
                "CgiGetTrackInfo",
                json!({"ids": ids, "types": types}),
                Some(comm.clone()),
                None,
            )
            .await?;
        let data = val.as_object().ok_or_else(|| {
            QqError::Message("qqmusic: missing song feed track details".into())
        })?;
        let Some(raw) = data.get("tracks") else {
            return Err(QqError::Message(
                "qqmusic: missing song feed track details".into(),
            ));
        };
        if raw.is_null() {
            return Err(QqError::Message(
                "qqmusic: missing song feed track details".into(),
            ));
        }
        Ok(self.convert_tracks(&objects(data, &["tracks"])))
    }

    fn square_comm(&self) -> (Map<String, Value>, String) {
        let s = self.session_snapshot();
        let uin = if !s.music_id.is_empty() && !s.music_key.is_empty() {
            s.music_id
        } else {
            "0".to_string()
        };
        let mut comm = Map::new();
        comm.insert("format".into(), Value::from("json"));
        comm.insert("ct".into(), Value::from(24));
        comm.insert("cv".into(), Value::from(2276));
        comm.insert("platform".into(), Value::from("wk_v17"));
        comm.insert("inCharset".into(), Value::from("utf-8"));
        comm.insert("outCharset".into(), Value::from("utf-8"));
        comm.insert("notice".into(), Value::from(0));
        comm.insert("needNewCode".into(), Value::from(1));
        comm.insert("uin".into(), Value::from(uin.as_str()));
        (comm, uin)
    }

    async fn rpc_square(
        &self,
        module: &str,
        method: &str,
        param: Value,
    ) -> Result<Value, QqError> {
        let (comm, _) = self.square_comm();
        let mut last_err = None;
        for attempt in 0..3 {
            match self
                .rpc_with_comm(module, method, param.clone(), Some(comm.clone()), None)
                .await
            {
                Ok(v) => return Ok(v),
                Err(QqError::Protocol(p)) if p.code == 500003 || p.global_code == 500003 => {
                    last_err = Some(QqError::Protocol(p));
                    if attempt == 2 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis((attempt as u64 + 1) * 300)).await;
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap())
    }

    pub async fn playlist_square_tabs(&self) -> Result<Vec<SquareTab>, QqError> {
        #[derive(Deserialize)]
        struct Resp {
            #[serde(rename = "List", default)]
            list: Vec<SquareTab>,
        }
        let val = self
            .rpc_square("music.playlist.PlaylistSquare", "GetSquareTab", json!({}))
            .await?;
        let resp: Resp = serde_json::from_value(val)?;
        Ok(resp.list.into_iter().filter(|t| !t.name.is_empty()).collect())
    }

    pub async fn playlist_all_tags(&self) -> Result<Vec<CategoryGroup>, QqError> {
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            v_group: Vec<CategoryGroup>,
        }
        let val = self
            .rpc_square(
                "music.playlist.PlaylistSquare",
                "GetAllTag",
                json!({"qq": ""}),
            )
            .await?;
        let resp: Resp = serde_json::from_value(val)?;
        let mut out = Vec::with_capacity(resp.v_group.len());
        for mut g in resp.v_group {
            if g.name.is_empty() {
                continue;
            }
            g.tags.retain(|t| t.id > 0 && !t.name.is_empty());
            if !g.tags.is_empty() {
                out.push(g);
            }
        }
        Ok(out)
    }

    pub async fn playlist_square_feed(
        &self,
        from: usize,
        size: usize,
        include_head: bool,
    ) -> Result<SquareFeedPage, QqError> {
        let size = size.clamp(1, 200);
        let val = self
            .rpc_square(
                "music.playlist.PlaylistSquare",
                "GetRecommendWhole",
                json!({
                    "IsReqHead": include_head,
                    "IsReqFeed": true,
                    "FeedReq": {
                        "From": from,
                        "Size": size,
                    }
                }),
            )
            .await?;
        let data = val
            .as_object()
            .ok_or_else(|| QqError::Message("qqmusic: malformed square feed".into()))?;
        let mut page = SquareFeedPage::default();
        if let Some(head) = obj(data.get("HeadRsp")) {
            for entry in objects(head, &["List"]) {
                let pl = parse_square_playlist(entry);
                if pl.id > 0 {
                    page.head.push(pl);
                }
            }
        }
        if let Some(feed) = obj(data.get("FeedRsp")) {
            for entry in objects(feed, &["List"]) {
                let pl = parse_square_playlist(entry);
                if pl.id > 0 {
                    page.items.push(pl);
                }
            }
            let has_more = feed
                .get("HasMore")
                .and_then(|v| v.as_bool())
                .unwrap_or_else(|| number(feed, &["HasMore"]) == 1);
            page.limit = number(feed, &["FromLimit"]).max(0) as usize;
            page.has_more = has_more && !page.items.is_empty();
        }
        Ok(page)
    }

    pub async fn category_basic(&self, category_id: i64) -> Result<CategoryInfo, QqError> {
        if category_id <= 0 {
            return Err(QqError::Message(format!(
                "qqmusic: invalid category id {category_id}"
            )));
        }
        let (_, uin) = self.square_comm();
        let val = self
            .rpc_square(
                "playlist.PlayListCategoryServer",
                "get_category_basic",
                json!({"caller": uin, "category_id": category_id}),
            )
            .await?;
        let data = val
            .as_object()
            .ok_or_else(|| QqError::Message("qqmusic: malformed category basic".into()))?;
        let cat = obj(data.get("category"))
            .filter(|m| !m.is_empty())
            .unwrap_or(data);
        let mut info = CategoryInfo {
            id: category_id,
            name: text(cat, &["name", "title"]),
            children: Vec::new(),
        };
        for item in objects(cat, &["v_child"]) {
            let child = lilt_core::CategoryTag {
                id: number(item, &["id", "category_id", "cid"]),
                name: text(item, &["name", "title"]),
                source: number(item, &["source"]) as i32,
                ..Default::default()
            };
            if child.id > 0 && !child.name.is_empty() {
                info.children.push(child);
            }
        }
        Ok(info)
    }

    pub async fn category_playlists(
        &self,
        category_id: i64,
        mut title_id: i64,
        page: usize,
        last_id: &str,
        size: usize,
        ai: bool,
    ) -> Result<CategoryPlaylistsPage, QqError> {
        if category_id <= 0 {
            return Err(QqError::Message(format!(
                "qqmusic: invalid category id {category_id}"
            )));
        }
        if title_id <= 0 {
            title_id = category_id;
        }
        let size = size.clamp(1, 100);
        let (_, uin) = self.square_comm();
        let (module, method, param) = if ai {
            (
                "music.playlist.AiPlCategory",
                "get_ai_category_content",
                json!({
                    "caller": uin,
                    "category_id": category_id,
                    "titleid": title_id,
                    "size": size,
                    "order": 5,
                    "is_parent": 0,
                    "page": page,
                    "use_page": 1,
                }),
            )
        } else {
            (
                "playlist.PlayListCategoryServer",
                "get_category_content",
                json!({
                    "caller": uin,
                    "category_id": category_id,
                    "titleid": title_id,
                    "size": size,
                    "order": 5,
                    "is_parent": 0,
                    "last_id": last_id,
                }),
            )
        };
        let val = self.rpc_square(module, method, param).await?;
        let data = val
            .as_object()
            .ok_or_else(|| QqError::Message("qqmusic: malformed category playlists".into()))?;
        let content = obj(data.get("content"))
            .filter(|m| !m.is_empty())
            .unwrap_or(data);
        let mut out = Vec::new();
        let mut next_last_id = String::new();
        for entry in objects(content, &["v_item"]) {
            let pl = parse_square_playlist(entry);
            if pl.id > 0 {
                next_last_id = pl.id.to_string();
                out.push(pl);
            }
        }
        let total = number(content, &["total_cnt"]).max(0) as usize;
        let has_more = if ai {
            !out.is_empty()
                && ((total == 0 && out.len() >= size) || (total > 0 && (page + 1) * size < total))
        } else {
            let mut hm = !out.is_empty() && !next_last_id.is_empty() && next_last_id != last_id;
            if total > 0 && out.len() >= total && last_id.is_empty() {
                hm = false;
            }
            hm
        };
        Ok(CategoryPlaylistsPage {
            items: out,
            total,
            last_id: next_last_id,
            has_more,
        })
    }

    pub async fn category_play_tracks(
        &self,
        category_id: i64,
        ai: bool,
    ) -> Result<Vec<Track>, QqError> {
        if category_id <= 0 {
            return Err(QqError::Message(format!(
                "qqmusic: invalid category id {category_id}"
            )));
        }
        let (module, method) = if ai {
            ("music.playlist.AiPlCategory", "get_ai_category_playtrack")
        } else {
            ("music.playlist.PlayListCategory", "get_category_playtrack")
        };
        let val = self
            .rpc_square(module, method, json!({"category_id": category_id}))
            .await?;
        let data = val
            .as_object()
            .ok_or_else(|| QqError::Message("qqmusic: malformed category tracks".into()))?;
        let raw_entries = objects(
            data,
            &[
                "songlist",
                "track_list",
                "tracks",
                "v_song",
                "v_track",
                "list",
                "song_list",
                "vec_song",
                "v_item",
            ],
        );
        let unwrapped: Vec<&Map<String, Value>> = raw_entries
            .into_iter()
            .map(|e| {
                obj(e.get("song"))
                    .filter(|m| !m.is_empty())
                    .or_else(|| obj(e.get("track")).filter(|m| !m.is_empty()))
                    .unwrap_or(e)
            })
            .collect();
        Ok(self.convert_tracks(&unwrapped))
    }

    pub async fn personal_fm(&self, mode: &str) -> Result<Vec<Track>, QqError> {
        if mode != FM_DEFAULT {
            return Err(QqError::Unsupported);
        }
        if self.session_snapshot().music_key.is_empty() {
            return Err(QqError::AuthRequired);
        }
        let val = self
            .rpc_value(
                "music.radioProxy.MbTrackRadioSvr",
                "get_radio_track",
                json!({"id": 99, "firstplay": 1, "num": 15}),
            )
            .await?;
        let data = val
            .as_object()
            .ok_or_else(|| QqError::Message("qqmusic: malformed personal fm".into()))?;
        Ok(self.convert_tracks(&objects(data, &["tracks"])))
    }

    pub async fn thread_comments(
        &self,
        thread: &str,
        offset: usize,
        limit: usize,
    ) -> Result<CommentsPage, QqError> {
        let _id = thread
            .parse::<i64>()
            .map_err(|_| QqError::Message("qqmusic: invalid comment thread id".into()))?;
        let limit = limit.clamp(1, 25);
        let cursor = if offset > 0 {
            let map = self.comment_cursors.lock();
            let c = map
                .get(thread)
                .and_then(|m| m.get(&offset))
                .cloned()
                .ok_or_else(|| {
                    QqError::Message("QQ 评论分页游标已失效，请重新打开评论".into())
                })?;
            if c.sequence.is_empty() {
                return Err(QqError::Message(
                    "QQ 评论分页游标已失效，请重新打开评论".into(),
                ));
            }
            c
        } else {
            CommentCursor {
                sequence: String::new(),
                page: 0,
                total: 0,
                version: Value::String("0".into()),
            }
        };

        let (data, hot_data) = if offset == 0 {
            let latest_fut = self.read_comment_page(thread, limit, &cursor, false);
            let empty_cur = CommentCursor {
                sequence: String::new(),
                page: 0,
                total: 0,
                version: Value::String("0".into()),
            };
            let hot_fut = self.read_comment_page(thread, limit, &empty_cur, true);
            let (d, h) = tokio::join!(latest_fut, hot_fut);
            (d?, Some(h?))
        } else {
            (
                self.read_comment_page(thread, limit, &cursor, false)
                    .await?,
                None,
            )
        };

        let cl = data
            .comment_list
            .as_ref()
            .ok_or_else(|| QqError::Message("QQ 音乐未返回评论列表".into()))?;
        let latest = decode_comments(&data)?;
        let mut result = CommentsPage {
            total: cl.total,
            latest,
            hot: Vec::new(),
            more: false,
        };
        if let Some(hd) = hot_data {
            result.hot = decode_comments(&hd)?;
        }
        if let Some(entries) = &cl.comments {
            if let Some(last) = entries.last() {
                let next = text(last, &["SeqNo"]);
                let more_flag = cl
                    .has_more
                    .as_ref()
                    .is_some_and(|v| v == 1 || v.as_bool() == Some(true));
                result.more = !next.is_empty() && more_flag;
                if result.more {
                    let mut cursors = self.comment_cursors.lock();
                    let by_offset = if offset == 0 {
                        let e = cursors.entry(thread.to_string()).or_default();
                        e.clear();
                        e
                    } else {
                        cursors.entry(thread.to_string()).or_default()
                    };
                    by_offset.insert(
                        offset + result.latest.len(),
                        CommentCursor {
                            sequence: next,
                            page: cursor.page + 1,
                            total: result.total,
                            version: data.total_ver.clone().unwrap_or(Value::String("0".into())),
                        },
                    );
                }
            }
        }
        Ok(result)
    }

    async fn read_comment_page(
        &self,
        thread: &str,
        limit: usize,
        cursor: &CommentCursor,
        hot: bool,
    ) -> Result<CommentResponse, QqError> {
        let mut param = Map::new();
        param.insert("BizType".into(), Value::from(1));
        param.insert("BizId".into(), Value::from(thread));
        param.insert("PageSize".into(), Value::from(limit));
        param.insert("PageNum".into(), Value::from(cursor.page));
        param.insert(
            "LastCommentSeqNo".into(),
            Value::from(cursor.sequence.as_str()),
        );
        param.insert("PicEnable".into(), Value::from(1));
        let method = if hot {
            param.insert("HotType".into(), Value::from(1));
            param.insert("WithAirborne".into(), Value::from(0));
            "GetHotCommentList"
        } else {
            param.insert("FromCommentId".into(), Value::from(""));
            param.insert("WithHot".into(), Value::from(0));
            param.insert("LastTotal".into(), Value::from(cursor.total));
            param.insert("LastTotalVer".into(), cursor.version.clone());
            "GetNewCommentList"
        };
        let mut comm = Map::new();
        comm.insert("ct".into(), Value::from(24));
        comm.insert("cv".into(), Value::from(0));
        let mut extra = HashMap::new();
        extra.insert("Cookie".into(), String::new());
        let val = self
            .rpc_with_comm(
                "music.globalComment.CommentRead",
                method,
                Value::Object(param),
                Some(comm),
                Some(&extra),
            )
            .await?;
        Ok(serde_json::from_value(val)?)
    }

    pub async fn user_detail(&self, id: i64) -> Result<User, QqError> {
        let p = self.account().await?;
        let Some(p) = p else {
            return Err(QqError::Unsupported);
        };
        if p.user_id != id {
            return Err(QqError::Unsupported);
        }
        Ok(User {
            user_id: p.user_id,
            nickname: p.nickname,
            avatar_url: p.avatar_url,
            ..Default::default()
        })
    }
}

#[derive(Deserialize)]
struct CommentListPayload {
    #[serde(rename = "Comments")]
    comments: Option<Vec<Map<String, Value>>>,
    #[serde(rename = "Total", default)]
    total: i32,
    #[serde(rename = "HasMore")]
    has_more: Option<Value>,
}

#[derive(Deserialize)]
struct CommentResponse {
    #[serde(rename = "TotalVer")]
    total_ver: Option<Value>,
    #[serde(rename = "CommentList")]
    comment_list: Option<CommentListPayload>,
}

fn decode_comments(data: &CommentResponse) -> Result<Vec<Comment>, QqError> {
    let cl = data
        .comment_list
        .as_ref()
        .ok_or_else(|| QqError::Message("QQ 音乐未返回评论列表".into()))?;
    let entries = cl
        .comments
        .as_ref()
        .ok_or_else(|| QqError::Message("QQ 音乐未返回评论列表".into()))?;
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let remote = text(entry, &["CmId"]);
        if remote.is_empty() {
            continue;
        }
        let mut id = number(entry, &["CmId"]);
        if id == 0 {
            id = (fnv1a_64(remote.as_bytes()) & 0x7fff_ffff_ffff_ffff) as i64;
        }
        out.push(Comment {
            id,
            remote_id: remote,
            user: CommentUser {
                id: 0,
                nickname: text(entry, &["Nick"]),
                avatar_url: text(entry, &["Avatar"]),
            },
            content: html_unescape(&text(entry, &["Content"])),
            time_ms: number(entry, &["PubTime"]) * 1000,
            liked_count: number(entry, &["PraiseNum"]) as i32,
            ..Default::default()
        });
    }
    if !entries.is_empty() && out.is_empty() {
        return Err(QqError::Message("QQ 音乐未返回有效评论".into()));
    }
    Ok(out)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn html_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
}

#[derive(Deserialize)]
struct SongFeedNicheCard {
    #[serde(default)]
    id: String,
    #[serde(rename = "type", default)]
    kind: i32,
}

#[derive(Deserialize)]
struct SongFeedNiche {
    #[serde(default)]
    v_card: Vec<SongFeedNicheCard>,
}

#[derive(Deserialize)]
struct SongFeedMiscellany {
    #[serde(rename = "songList", default)]
    song_list: String,
}

#[derive(Deserialize)]
struct SongFeedShelf {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    title_template: String,
    #[serde(default)]
    title_content: String,
    #[serde(default)]
    miscellany: Option<SongFeedMiscellany>,
    #[serde(default)]
    v_niche: Vec<SongFeedNiche>,
}

impl SongFeedShelf {
    fn song_ids(&self) -> Vec<i64> {
        let mut cards = Vec::new();
        let mut songs = HashSet::new();
        let mut other = HashSet::new();
        for niche in &self.v_niche {
            for card in &niche.v_card {
                let Ok(id) = card.id.parse::<i64>() else {
                    continue;
                };
                if id <= 0 {
                    continue;
                }
                if card.kind == 200 {
                    songs.insert(id);
                    cards.push(id);
                } else {
                    other.insert(id);
                }
            }
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        if let Some(misc) = &self.miscellany {
            for raw in misc.song_list.split(',') {
                if let Ok(id) = raw.trim().parse::<i64>() {
                    if id > 0 && (!other.contains(&id) || songs.contains(&id)) && seen.insert(id) {
                        out.push(id);
                    }
                }
            }
        }
        if out.is_empty() {
            for id in cards {
                if id > 0 && (!other.contains(&id) || songs.contains(&id)) && seen.insert(id) {
                    out.push(id);
                }
            }
        }
        out
    }
}

#[derive(Deserialize)]
struct SongFeedBatch {
    retcode: Option<i64>,
    load_mark: Option<i64>,
    v_shelf: Option<Vec<SongFeedShelf>>,
}

pub fn set_playlist_info(p: &mut Playlist, info: &Map<String, Value>) {
    p.name = text(info, &["title"]);
    p.cover_url = text(info, &["picurl"]);
    p.description = text(info, &["desc"]);
    p.creator.nickname = text(info, &["host_nick"]);
}

pub fn playlist_has_more(data: &Map<String, Value>) -> bool {
    data.get("hasmore")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || number(data, &["hasmore"]) == 1
}

pub fn playlist_song_entries<'a>(
    data: &'a Map<String, Value>,
    module: &str,
    method: &str,
) -> Result<Vec<&'a Map<String, Value>>, QqError> {
    for key in ["code", "subcode"] {
        if let Some(raw) = data.get(key) {
            let code = raw.as_i64().ok_or_else(|| {
                QqError::Message(format!("qqmusic: invalid playlist {key}"))
            })?;
            if code != 0 {
                return Err(QqError::Protocol(ProtocolError {
                    global_code: 0,
                    code,
                    module: module.into(),
                    method: method.into(),
                }));
            }
        }
    }
    let arr = data
        .get("songlist")
        .and_then(|v| v.as_array())
        .ok_or_else(|| QqError::Message("qqmusic: missing playlist song list".into()))?;
    Ok(arr.iter().filter_map(|v| v.as_object()).collect())
}

fn parse_square_playlist(entry: &Map<String, Value>) -> Playlist {
    let basic = obj(entry.get("basic"))
        .filter(|m| !m.is_empty())
        .or_else(|| {
            obj(entry.get("Playlist"))
                .and_then(|p| obj(p.get("basic")))
                .filter(|m| !m.is_empty())
        })
        .unwrap_or(entry);
    let mut p = Playlist {
        id: number(basic, &["tid", "dissid", "id"]),
        name: text(basic, &["title", "dissname", "name"]),
        description: text(basic, &["desc", "description"]),
        track_count: number(basic, &["song_cnt", "song_num", "songnum"]) as i32,
        play_count: number(basic, &["play_cnt", "listen_num", "listennum"]) as f64,
        ..Default::default()
    };
    if let Some(cover) = obj(basic.get("cover")).filter(|m| !m.is_empty()) {
        p.cover_url = text(
            cover,
            &["default_url", "big_url", "medium_url", "small_url"],
        );
    }
    if p.cover_url.is_empty() {
        p.cover_url = text(basic, &["cover_url", "imgurl", "picurl", "logo"]);
    }
    if let Some(creator) = obj(basic.get("creator")).filter(|m| !m.is_empty()) {
        p.creator.nickname = text(creator, &["nick", "nickname", "name"]);
    }
    p
}
