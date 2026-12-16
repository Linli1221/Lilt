use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{Datelike, FixedOffset, NaiveDate, NaiveDateTime, TimeZone};
use lilt_core::{AlbumProfile, Artist, Membership, Playlist, Track};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::auth_response::hash33;
use crate::client::QqMusicClient;
use crate::error::{ProtocolError, QqError};
use crate::models::{
    number, obj, objects, parse_album, parse_artist, parse_date_ms, parse_number, text, Session,
};
use crate::playlist_paging::{
    decode_liked_songs_page, prefetch_playlist_pages, PageFetchFn, PlaylistPage, PLAYLIST_PAGE_SIZE,
};

const LIKED_ALBUMS_PATH: &str = "/fav/fcgi-bin/fcg_get_profile_order_asset.fcg";
const PURCHASED_PATH: &str = "/shop/fcgi-bin/fcg_get_order";

impl QqMusicClient {
    pub async fn signed_session(&self) -> Result<Session, QqError> {
        let s = self.active_session().await?;
        if !s.valid() {
            return Err(QqError::AuthRequired);
        }
        Ok(s)
    }

    async fn owned_playlists_raw(&self) -> Result<Map<String, Value>, QqError> {
        let s = self.signed_session().await?;
        let val = self
            .rpc_value(
                "music.musicasset.PlaylistBaseRead",
                "GetPlaylistByUin",
                json!({"uin": s.music_id}),
            )
            .await?;
        val.as_object()
            .cloned()
            .ok_or_else(|| QqError::Message("qqmusic: malformed owned playlists".into()))
    }

    pub async fn user_playlists(
        &self,
        uid: i64,
    ) -> Result<(Vec<Playlist>, Vec<Playlist>), QqError> {
        let s = self.signed_session().await?;
        if uid.to_string() != s.music_id {
            return Err(QqError::Unsupported);
        }

        let owned_fut = self.owned_playlists_raw();
        let saved_fut = async {
            if s.encrypt_uin.is_empty() {
                Ok(Vec::new())
            } else {
                self.saved_playlists(&s.encrypt_uin).await
            }
        };
        let (owned_res, saved_res) = tokio::join!(owned_fut, saved_fut);
        let owned_data = owned_res?;
        let saved = saved_res?;

        let mut made = Vec::new();
        for o in objects(&owned_data, &["v_playlist"]) {
            let mut p = library_playlist(o);
            p.creator.user_id = uid;
            if p.id > 0 {
                self.registry.remember_owned_playlist(p.id, &s.music_id);
                if p.special_type == 5 {
                    made.insert(0, p);
                } else {
                    made.push(p);
                }
            }
        }
        Ok((made, saved))
    }

    async fn saved_playlists(&self, encrypt_uin: &str) -> Result<Vec<Playlist>, QqError> {
        let mut saved = Vec::new();
        let mut seen = HashSet::new();
        let mut offset = 0usize;
        while offset < 10_000 {
            let val = self
                .rpc_value(
                    "music.musicasset.PlaylistFavRead",
                    "CgiGetPlaylistFavInfo",
                    json!({"uin": encrypt_uin, "offset": offset, "size": 100}),
                )
                .await?;
            let page = val
                .as_object()
                .ok_or_else(|| QqError::Message("qqmusic: malformed saved playlists".into()))?;
            let items = objects(page, &["v_list"]);
            let mut fresh = 0usize;
            for o in &items {
                let p = library_playlist(o);
                if p.id > 0 && seen.insert(p.id) {
                    saved.push(p);
                    fresh += 1;
                }
            }
            if !library_more(page) || items.is_empty() || fresh == 0 {
                return Ok(saved);
            }
            offset += items.len();
        }
        Err(QqError::Message("QQ 音乐收藏歌单过多，未能完整读取".into()))
    }

    pub async fn daily_songs(&self) -> Result<Vec<Track>, QqError> {
        self.signed_session().await?;
        let val = self
            .rpc_value(
                "music.srfDissInfo.aiDissInfo",
                "uniform_get_Dissinfo",
                json!({"dirid": 202, "optype": 3, "tag": 1, "userinfo": 0, "pic_dpi": 300}),
            )
            .await?;
        let data = val
            .as_object()
            .ok_or_else(|| QqError::Message("qqmusic: malformed daily songs".into()))?;
        if let Some(code) = data.get("code") {
            if code != 0 {
                return Err(QqError::Message(format!("qqmusic: daily songs code {code}")));
            }
        }
        Ok(self.convert_tracks(&objects(data, &["songlist"])))
    }

    pub async fn liked_ids(self: &Arc<Self>, uid: i64) -> Result<Vec<i64>, QqError> {
        let s = self.signed_session().await?;
        if uid.to_string() != s.music_id {
            return Err(QqError::Unsupported);
        }
        if s.encrypt_uin.is_empty() {
            return Err(QqError::Message("QQ 音乐登录凭证缺少账号标识，请重新登录".into()));
        }
        let this = Arc::clone(self);
        let enc_uin = s.encrypt_uin.clone();
        let fetch_page: PageFetchFn<i64> = Arc::new(move |offset: usize| {
            let this = Arc::clone(&this);
            let enc_uin = enc_uin.clone();
            Box::pin(async move {
                let val = this
                    .rpc_with_comm(
                        "music.srfDissInfo.DissInfo",
                        "CgiGetDiss",
                        json!({
                            "disstid": 0,
                            "dirid": 201,
                            "tag": true,
                            "song_begin": offset,
                            "song_num": PLAYLIST_PAGE_SIZE,
                            "userinfo": true,
                            "orderlist": true,
                            "enc_host_uin": enc_uin,
                        }),
                        None,
                        None,
                    )
                    .await?;
                let data = val
                    .as_object()
                    .ok_or_else(|| QqError::Message("qqmusic: invalid liked songs".into()))?;
                decode_liked_songs_page(data)
            })
        });

        let first = fetch_page(0).await?;
        let total = first.total as usize;
        let cap_hint = if total > first.items.len() && total <= 100_000 {
            total
        } else {
            first.items.len()
        };
        let mut ids = Vec::with_capacity(cap_hint);
        let mut seen = HashSet::with_capacity(cap_hint);

        let mut append_unique = |page: &PlaylistPage<i64>| -> (usize, usize) {
            let mut fresh = 0usize;
            for &id in &page.items {
                if seen.insert(id) {
                    ids.push(id);
                    fresh += 1;
                }
            }
            (fresh, ids.len())
        };
        let is_done = |page: &PlaylistPage<i64>, ids_len: usize| -> bool {
            !page.more || (page.total > 0 && ids_len as i64 >= page.total)
        };

        let (first_fresh, first_len) = append_unique(&first);
        if is_done(&first, first_len) {
            return Ok(ids);
        }
        if first.raw_count == 0 || first_fresh == 0 {
            return Err(QqError::Message("QQ 音乐喜欢歌曲列表未能完整读取".into()));
        }

        let mut offset = first.raw_count;
        if first.raw_count == PLAYLIST_PAGE_SIZE && total > PLAYLIST_PAGE_SIZE && total <= 100_000 {
            let pages = (total - 1) / PLAYLIST_PAGE_SIZE;
            for res in prefetch_playlist_pages(pages, Arc::clone(&fetch_page)).await {
                let page = res?;
                let (fresh, cur_len) = append_unique(&page);
                if is_done(&page, cur_len) {
                    return Ok(ids);
                }
                if page.raw_count == 0 || fresh == 0 {
                    return Err(QqError::Message("QQ 音乐喜欢歌曲列表未能完整读取".into()));
                }
                offset += page.raw_count;
                if page.raw_count < PLAYLIST_PAGE_SIZE {
                    break;
                }
            }
        }

        while offset < 100_000 {
            let page = fetch_page(offset).await?;
            let (fresh, cur_len) = append_unique(&page);
            if is_done(&page, cur_len) {
                return Ok(ids);
            }
            if page.raw_count == 0 || fresh == 0 {
                return Err(QqError::Message("QQ 音乐喜欢歌曲列表未能完整读取".into()));
            }
            offset += page.raw_count;
        }
        Err(QqError::Message("QQ 音乐喜欢歌曲列表过多，未能完整读取".into()))
    }

    pub async fn liked_albums(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<AlbumProfile>, bool), QqError> {
        let s = self.signed_session().await?;
        let limit = limit.clamp(1, 100);
        let sin = offset.to_string();
        let ein = (offset + limit - 1).to_string();

        #[derive(Deserialize)]
        struct BodyData {
            #[serde(default)]
            albumlist: Option<Vec<Value>>,
            #[serde(default)]
            totalalbum: Option<i64>,
        }
        #[derive(Deserialize)]
        struct Body {
            data: Option<BodyData>,
        }

        let raw = self
            .cgi(
                LIKED_ALBUMS_PATH,
                &[
                    ("ct", "20"),
                    ("cid", "205360956"),
                    ("userid", &s.music_id),
                    ("reqtype", "2"),
                    ("sin", &sin),
                    ("ein", &ein),
                ],
            )
            .await?;
        let parsed: Body = serde_json::from_value(Value::Object(raw))?;
        let Some(data) = parsed.data else {
            return Err(QqError::Message("QQ 音乐未返回收藏专辑列表".into()));
        };
        let Some(total) = data.totalalbum else {
            return Err(QqError::Message("QQ 音乐未返回收藏专辑列表".into()));
        };
        if total < 0 {
            return Err(QqError::Message("QQ 音乐未返回收藏专辑列表".into()));
        }
        let Some(album_list) = data.albumlist else {
            if total > 0 {
                return Err(QqError::Message("QQ 音乐收藏专辑列表不完整".into()));
            }
            return Ok((Vec::new(), false));
        };
        if album_list.is_empty() && (offset as i64) < total {
            return Err(QqError::Message("QQ 音乐收藏专辑列表不完整".into()));
        }

        let mut albums = Vec::with_capacity(album_list.len());
        for entry_val in album_list {
            let entry = entry_val
                .as_object()
                .ok_or_else(|| QqError::Message("QQ 音乐未返回收藏专辑标识".into()))?;
            let mut alb = parse_album(entry);
            if alb.id <= 0 {
                return Err(QqError::Message("QQ 音乐未返回收藏专辑标识".into()));
            }
            if alb.pic_url.is_empty() {
                alb.pic_url = text(entry, &["picurl", "picUrl", "albumPicUrl"]);
            }
            self.registry.put_album(alb.clone());

            let mut artists = Vec::new();
            for singer in objects(entry, &["singers", "singer"]) {
                let art = parse_artist(singer);
                self.registry.put_artist(art.clone());
                artists.push(art);
            }
            if artists.is_empty() {
                let art = Artist {
                    id: number(entry, &["singerid", "singerID", "singer_id"]),
                    mid: text(
                        entry,
                        &["singermid", "singerMID", "singerMid", "singer_mid"],
                    ),
                    name: text(entry, &["singerName", "singername", "singer_name"]),
                };
                if !art.name.is_empty() {
                    artists.push(art);
                }
            }
            let publish_time =
                parse_date_ms(&text(entry, &["release_time", "publishDate", "pubtime"]));
            albums.push(AlbumProfile {
                album: alb,
                artists,
                publish_time,
                size: number(entry, &["song_count", "songnum", "totalNum"]) as i32,
                ..Default::default()
            });
        }
        let more = (offset as i64) + (albums.len() as i64) < total;
        Ok((albums, more))
    }

    async fn album_favorite_owner(&self, mid: &str) -> Result<(Session, Value), QqError> {
        let s = self.signed_session().await?;
        if mid.is_empty() || mid.len() > 64 || !mid.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(QqError::Message("qqmusic: invalid album MID".into()));
        }
        let owner = s
            .music_id
            .parse::<i64>()
            .map_err(|_| QqError::Message("QQ 音乐登录凭证缺少账号标识，请重新登录".into()))?;
        if owner <= 0 {
            return Err(QqError::Message("QQ 音乐登录凭证缺少账号标识，请重新登录".into()));
        }
        let status_owner = if owner <= (1i64 << 53) - 1 {
            Value::from(owner)
        } else {
            Value::from(s.music_id.as_str())
        };
        Ok((s, status_owner))
    }

    pub async fn album_liked(&self, mid: &str) -> Result<bool, QqError> {
        let (_, owner) = self.album_favorite_owner(mid).await?;
        let val = self
            .rpc_value(
                "music.musicasset.AlbumFavRead",
                "IsAlbumFan",
                json!({"uin": owner, "v_albumMid": [mid]}),
            )
            .await?;
        let data = val
            .as_object()
            .ok_or_else(|| QqError::Message("QQ 音乐未返回专辑收藏状态".into()))?;
        let liked = obj(data.get("m_fan"))
            .and_then(|m| m.get(mid))
            .and_then(|v| v.as_bool())
            .ok_or_else(|| QqError::Message("QQ 音乐未返回专辑收藏状态".into()))?;
        Ok(liked)
    }

    pub async fn like_album_by_mid(&self, mid: &str, liked: bool) -> Result<(), QqError> {
        let (s, _) = self.album_favorite_owner(mid).await?;
        let current = self.album_liked(mid).await?;
        if current == liked {
            return Ok(());
        }
        let method = if liked { "FavAlbum" } else { "CancelFavAlbum" };

        #[derive(Deserialize)]
        struct WriteResp {
            result: Option<i64>,
            #[serde(rename = "v_failedAlbumId")]
            failed_ids: Option<Vec<Value>>,
            #[serde(rename = "v_failedAlbumMid")]
            failed_mids: Option<Vec<Value>>,
        }

        let resp: WriteResp = self
            .rpc(
                "music.musicasset.AlbumFavWrite",
                method,
                json!({"uin": s.music_id, "v_albumMid": [mid]}),
            )
            .await?;
        let (Some(res_code), Some(f_ids), Some(f_mids)) =
            (resp.result, resp.failed_ids, resp.failed_mids)
        else {
            return Err(QqError::Message("QQ 音乐未确认专辑收藏的更改".into()));
        };
        if res_code != 0 || !f_ids.is_empty() || !f_mids.is_empty() {
            return Err(QqError::Message("QQ 音乐未确认专辑收藏的更改".into()));
        }
        let confirmed = self.album_liked(mid).await?;
        if confirmed != liked {
            return Err(QqError::Message("QQ 音乐未确认专辑收藏状态".into()));
        }
        Ok(())
    }

    pub async fn like_album_by_id(&self, album_id: i64, liked: bool) -> Result<(), QqError> {
        let mut mid = self.registry.album_mid(album_id);
        if mid.is_empty() {
            let detail = self.album_detail(album_id).await?;
            mid = detail.album.mid;
        }
        self.like_album_by_mid(&mid, liked).await
    }

    async fn write_result(
        &self,
        module: &str,
        method: &str,
        param: Value,
    ) -> Result<Map<String, Value>, QqError> {
        let val = self.rpc_value(module, method, param).await?;
        let data = val
            .as_object()
            .ok_or_else(|| QqError::Message(format!("qqmusic: {method} has no result")))?;
        if data.get("retCode").and_then(|v| v.as_i64()) != Some(0) {
            return Err(QqError::Message(format!(
                "qqmusic: {method} rejected (retCode {:?})",
                data.get("retCode")
            )));
        }
        obj(data.get("result"))
            .cloned()
            .ok_or_else(|| QqError::Message(format!("qqmusic: {method} has no result")))
    }

    pub async fn like(self: &Arc<Self>, id: i64, liked: bool) -> Result<(), QqError> {
        self.signed_session().await?;
        let tracks = self.song_details(&[id]).await?;
        if tracks.len() != 1 || tracks[0].id != id || tracks[0].mid.is_empty() {
            return Err(QqError::Message("qqmusic: song identity not found".into()));
        }
        let mid = tracks[0].mid.clone();
        let read_fav = || async {
            let val = self
                .rpc_value(
                    "music.musicasset.SongFavRead",
                    "IsSongFanByMid",
                    json!({"v_songMid": [mid]}),
                )
                .await?;
            let val_map = val
                .as_object()
                .ok_or_else(|| QqError::Message("qqmusic: invalid liked status".into()))?;
            let b = obj(val_map.get("m_fan"))
                .and_then(|m| m.get(&mid))
                .and_then(|v| v.as_bool())
                .ok_or_else(|| QqError::Message("qqmusic: invalid liked status".into()))?;
            Ok::<bool, QqError>(b)
        };

        let current = read_fav().await?;
        if current == liked {
            return Ok(());
        }
        let method = if liked { "AddSonglist" } else { "DelSonglist" };
        self.write_result(
            "music.musicasset.PlaylistDetailWrite",
            method,
            json!({"dirId": 201, "v_songInfo": [{"songId": id, "songType": 0}]}),
        )
        .await?;
        let confirmed = read_fav().await?;
        if confirmed != liked {
            return Err(QqError::Message("QQ 音乐未确认喜欢状态的更改".into()));
        }
        Ok(())
    }

    async fn ordinary_playlist(&self, id: i64) -> Result<Map<String, Value>, QqError> {
        let data = self.owned_playlists_raw().await?;
        let mut found: Option<Map<String, Value>> = None;
        let mut matches = 0usize;
        for o in objects(&data, &["v_playlist"]) {
            if number(o, &["tid"]) == id {
                found = Some(o.clone());
                matches += 1;
            }
        }
        let Some(found) = found else {
            return Err(QqError::Message("只能编辑自己创建的普通歌单".into()));
        };
        let dir_id = number(&found, &["dirId"]);
        let dir_type = number(&found, &["dirType"]);
        if matches != 1 || dir_id <= 0 || dir_id >= 200 || dir_type != 0 {
            return Err(QqError::Message("只能编辑自己创建的普通歌单".into()));
        }
        let uin = text(&found, &["uin"]);
        if !uin.is_empty() && uin != self.session_snapshot().music_id {
            return Err(QqError::Message("不能编辑其他用户的歌单".into()));
        }
        Ok(found)
    }

    pub async fn create_playlist(&self, name: &str) -> Result<Playlist, QqError> {
        self.signed_session().await?;
        validate_playlist_name(name)?;
        let result = self
            .write_result(
                "music.musicasset.PlaylistBaseWrite",
                "AddPlaylist",
                json!({"dirName": name}),
            )
            .await?;
        let id = number(&result, &["tid"]);
        let dir = number(&result, &["dirId"]);
        if id <= 0 || dir <= 0 || dir >= 200 {
            return Err(QqError::Message("QQ 音乐未返回新歌单标识".into()));
        }
        let entry = self
            .ordinary_playlist(id)
            .await
            .map_err(|e| QqError::Message(format!("歌单创建后未能确认，请刷新歌单后检查: {e}")))?;
        if number(&entry, &["dirId"]) != dir {
            return Err(QqError::Message("QQ 音乐新歌单标识不一致".into()));
        }
        let mut p = library_playlist(&entry);
        let music_id = self.session_snapshot().music_id;
        p.creator.user_id = music_id.parse::<i64>().unwrap_or(0);
        self.registry.remember_owned_playlist(p.id, &music_id);
        Ok(p)
    }

    pub async fn rename_playlist(&self, id: i64, name: &str) -> Result<(), QqError> {
        validate_playlist_name(name)?;
        let entry = self.ordinary_playlist(id).await?;
        let dir = number(&entry, &["dirId"]);

        let read_settings = || async {
            let val = self
                .rpc_value(
                    "music.srfDissInfo.aiDissInfo",
                    "uniform_get_Dissinfo",
                    json!({"dirid": dir, "optype": 3, "tag": 1, "userinfo": 0, "pic_dpi": 300}),
                )
                .await?;
            let data = val.as_object().ok_or_else(|| {
                QqError::Message("QQ 音乐未返回歌单设置".into())
            })?;
            let info = obj(data.get("dirinfo"))
                .filter(|m| number(m, &["dirid"]) == dir)
                .ok_or_else(|| QqError::Message("QQ 音乐未返回歌单设置".into()))?;
            for field in ["title", "desc", "picurl", "picurl2"] {
                if !info.get(field).is_some_and(|v| v.is_string()) {
                    return Err(QqError::Message(
                        "QQ 音乐歌单设置不完整，无法保留后更名".into(),
                    ));
                }
            }
            let Some(tags) = info.get("tag").and_then(|v| v.as_array()) else {
                return Err(QqError::Message("QQ 音乐歌单标签设置不完整".into()));
            };
            if tags.len() > 3 {
                return Err(QqError::Message("QQ 音乐歌单标签设置不完整".into()));
            }
            Ok::<Map<String, Value>, QqError>(info.clone())
        };

        let before = read_settings().await?;
        let show = number(&before, &["dir_show"]);
        if (show != 1 && show != 2) || !text(&before, &["picurl2"]).is_empty() {
            return Err(QqError::Message("当前歌单设置暂不支持保留后重命名".into()));
        }
        let mut tags = Vec::new();
        for tag in objects(&before, &["tag"]) {
            let tag_id = number(tag, &["id"]);
            if tag_id <= 0 {
                return Err(QqError::Message("QQ 音乐歌单标签无效".into()));
            }
            tags.push(tag_id.to_string());
        }
        let desc = text(&before, &["desc"]);
        let picurl = text(&before, &["picurl"]);
        let result = self
            .write_result(
                "music.musicasset.PlaylistBaseWrite",
                "EditPlaylist",
                json!({
                    "dirId": dir,
                    "mask": 95,
                    "dirNewName": name,
                    "dirNewDesc": desc,
                    "dirNewPicUrl": picurl,
                    "dirNewPicUrl2": "",
                    "dirNewtaglist": tags.join(","),
                    "dirShow": show,
                }),
            )
            .await?;
        if number(&result, &["tid"]) != id || number(&result, &["dirId"]) != dir {
            return Err(QqError::Message("QQ 音乐未确认歌单更名".into()));
        }
        let after = read_settings().await?;
        if text(&after, &["title"]) != name
            || text(&after, &["desc"]) != desc
            || text(&after, &["picurl"]) != picurl
            || number(&after, &["dir_show"]) != show
        {
            return Err(QqError::Message("QQ 音乐未确认歌单设置，请刷新后检查".into()));
        }
        Ok(())
    }

    pub async fn add_to_playlist(&self, id: i64, songs: &[i64]) -> Result<(), QqError> {
        self.edit_playlist_songs(id, true, songs).await
    }

    pub async fn remove_from_playlist(&self, id: i64, songs: &[i64]) -> Result<(), QqError> {
        self.edit_playlist_songs(id, false, songs).await
    }

    async fn edit_playlist_songs(
        &self,
        id: i64,
        add: bool,
        songs: &[i64],
    ) -> Result<(), QqError> {
        if songs.is_empty() || songs.len() > 100 {
            return Err(QqError::Message("一次请选择 1–100 首歌曲".into()));
        }
        let entry = self.ordinary_playlist(id).await?;
        let dir = number(&entry, &["dirId"]);
        let mut values = Vec::with_capacity(songs.len());
        for &song in songs {
            if song <= 0 {
                return Err(QqError::Message("qqmusic: invalid song ID".into()));
            }
            values.push(json!({"songId": song, "songType": 0}));
        }
        let method = if add { "AddSonglist" } else { "DelSonglist" };
        let result = self
            .write_result(
                "music.musicasset.PlaylistDetailWrite",
                method,
                json!({"dirId": dir, "v_songInfo": values}),
            )
            .await?;
        let r_tid = number(&result, &["tid"]);
        let r_dir = number(&result, &["dirId"]);
        if r_tid == id && r_dir == dir {
            return Ok(());
        }
        if r_tid == 0 && r_dir == 0 {
            return Err(QqError::Message(
                "QQ 音乐未确认歌单歌曲的更改，请刷新后检查".into(),
            ));
        }
        Err(QqError::Message("QQ 音乐歌单写入结果不一致".into()))
    }

    pub async fn delete_playlist(&self, id: i64) -> Result<(), QqError> {
        let entry = self.ordinary_playlist(id).await?;
        let dir = number(&entry, &["dirId"]);
        let result = self
            .write_result(
                "music.musicasset.PlaylistBaseWrite",
                "DelPlaylist",
                json!({"dirId": dir}),
            )
            .await?;
        if number(&result, &["tid"]) != id
            || number(&result, &["dirId"]) != dir
            || number(&result, &["updateTime"]) != 0
        {
            return Err(QqError::Message("QQ 音乐未确认删除歌单".into()));
        }
        let data = self.owned_playlists_raw().await?;
        for o in objects(&data, &["v_playlist"]) {
            if number(o, &["tid"]) == id || number(o, &["dirId"]) == dir {
                return Err(QqError::Message("QQ 音乐删除后仍返回此歌单".into()));
            }
        }
        Ok(())
    }

    pub async fn unfavorite_playlist(&self, id: i64) -> Result<(), QqError> {
        let s = self.signed_session().await?;
        if id <= 0 {
            return Err(QqError::Message("qqmusic: invalid playlist ID".into()));
        }
        #[derive(Deserialize)]
        struct Resp {
            result: Option<i64>,
            #[serde(rename = "v_failedPlaylistId")]
            failed: Option<Vec<Value>>,
        }
        let resp: Resp = self
            .rpc(
                "music.musicasset.PlaylistFavWrite",
                "CancelFavPlaylist",
                json!({"uin": s.music_id, "v_playlistId": [id]}),
            )
            .await?;
        let (Some(code), Some(failed)) = (resp.result, resp.failed) else {
            return Err(QqError::Message("QQ 音乐未确认取消收藏歌单".into()));
        };
        if code != 0 || !failed.is_empty() {
            return Err(QqError::Message("QQ 音乐取消收藏歌单失败".into()));
        }
        Ok(())
    }

    async fn purchased_page(
        &self,
        kind: &str,
        list: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<Map<String, Value>>, bool), QqError> {
        let s = self.signed_session().await?;
        let limit = limit.clamp(1, 100);
        let token = hash33(&s.music_key, 5381).to_string();
        let start_str = offset.to_string();
        let num_str = limit.to_string();

        let body = self
            .cgi(
                PURCHASED_PATH,
                &[
                    ("from", "1"),
                    ("cmd", "sales_album"),
                    ("type", kind),
                    ("uin", &s.music_id),
                    ("start", &start_str),
                    ("num", &num_str),
                    ("platform", "yqq"),
                    ("ct", "24"),
                    ("cv", "4747474"),
                    ("inCharset", "utf-8"),
                    ("notice", "0"),
                    ("needNewCode", "1"),
                    ("g_tk", &token),
                    ("g_tk_new_20200303", &token),
                ],
            )
            .await?;
        let data = obj(body.get("data"))
            .ok_or_else(|| QqError::Message("qqmusic: missing purchased music data".into()))?;
        for key in ["code", "subcode"] {
            if let Some(raw) = data.get(key) {
                let code = raw.as_i64().ok_or_else(|| {
                    QqError::Message(format!("qqmusic: invalid purchased music {key}"))
                })?;
                if code != 0 {
                    return Err(QqError::Protocol(ProtocolError {
                        global_code: 0,
                        code,
                        module: "cgi".into(),
                        method: PURCHASED_PATH.into(),
                    }));
                }
            }
        }
        let count = data
            .get("total")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| QqError::Message("qqmusic: invalid purchased music total".into()))?;
        if count < 0 {
            return Err(QqError::Message("qqmusic: invalid purchased music total".into()));
        }
        let raw_list = data.get(list);
        if raw_list.is_none() || raw_list.is_some_and(|v| v.is_null()) {
            if count == 0 {
                return Ok((Vec::new(), false));
            }
            return Err(QqError::Message("qqmusic: missing purchased music list".into()));
        }
        let arr = raw_list
            .and_then(|v| v.as_array())
            .ok_or_else(|| QqError::Message("qqmusic: invalid purchased music list".into()))?;
        let mut entries = Vec::with_capacity(arr.len());
        for item in arr {
            entries.push(item.as_object().cloned().unwrap_or_default());
        }
        if entries.is_empty() && (offset as i64) < count {
            return Err(QqError::Message(
                "qqmusic: incomplete purchased music list".into(),
            ));
        }
        let more = (offset as i64) + (entries.len() as i64) < count;
        Ok((entries, more))
    }

    pub async fn purchased_songs(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<Track>, bool), QqError> {
        let (entries, more) = self.purchased_page("2", "songlist", limit, offset).await?;
        let mut tracks = Vec::with_capacity(entries.len());
        for entry in entries {
            let track = self.convert_track(&entry);
            if track.id <= 0 || track.mid.is_empty() {
                return Err(QqError::Message(
                    "qqmusic: missing purchased song identity".into(),
                ));
            }
            tracks.push(track);
        }
        Ok((tracks, more))
    }

    pub async fn purchased_albums(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<AlbumProfile>, bool), QqError> {
        let (entries, more) = self.purchased_page("1", "albumlist", limit, offset).await?;
        let mut albums = Vec::with_capacity(entries.len());
        for mut entry in entries {
            if entry.is_empty() {
                return Err(QqError::Message(
                    "qqmusic: missing purchased album identity".into(),
                ));
            }
            if text(
                &entry,
                &["mid", "albummid", "albumMID", "albumMid", "album_mid"],
            )
            .is_empty()
            {
                if let Some(pmid) = entry.get("pmid").cloned() {
                    entry.insert("mid".into(), pmid);
                }
            }
            let alb = parse_album(&entry);
            if alb.id <= 0 || alb.mid.is_empty() {
                return Err(QqError::Message(
                    "qqmusic: missing purchased album identity".into(),
                ));
            }
            self.registry.put_album(alb.clone());
            let mut artists = Vec::new();
            for singer in objects(&entry, &["singers"]) {
                let art = parse_artist(singer);
                self.registry.put_artist(art.clone());
                artists.push(art);
            }
            if artists.is_empty() {
                let art = Artist {
                    id: number(&entry, &["singerid", "singerID", "singer_id"]),
                    mid: text(
                        &entry,
                        &["singermid", "singerMID", "singerMid", "singer_mid"],
                    ),
                    name: text(
                        &entry,
                        &["singerName", "singername", "singer_name", "singer"],
                    ),
                };
                if !art.name.is_empty() {
                    artists.push(art);
                }
            }
            let publish_time = parse_date_ms(&text(&entry, &["release_time", "publishDate"]));
            albums.push(AlbumProfile {
                album: alb,
                artists,
                publish_time,
                size: number(&entry, &["song_count", "songnum", "totalNum"]) as i32,
                ..Default::default()
            });
        }
        Ok((albums, more))
    }

    pub async fn user_membership(&self) -> Result<Membership, QqError> {
        let s = self.session_snapshot();
        if s.music_id.is_empty() || s.music_key.is_empty() {
            return Err(QqError::AuthRequired);
        }
        #[derive(Deserialize)]
        struct Flags {
            #[serde(rename = "iVipFlag")]
            vip: Option<i64>,
            #[serde(rename = "HugeVip")]
            huge: Option<i64>,
        }
        #[derive(Deserialize)]
        struct Resp {
            #[serde(rename = "infoMap", default)]
            info: HashMap<String, Flags>,
        }

        let resp: Resp = self
            .rpc(
                "userInfo.VipQueryServer",
                "SRFVipQuery_V2",
                json!({"uin_list": [s.music_id]}),
            )
            .await?;
        let info = resp
            .info
            .get(&s.music_id)
            .ok_or_else(|| QqError::Message("QQ 音乐未返回会员状态".into()))?;
        let Some(huge) = info.huge else {
            return Ok(Membership::Unknown);
        };
        if huge == 1 {
            return Ok(Membership::Super);
        }
        if huge != 0 {
            return Ok(Membership::Unknown);
        }
        match info.vip {
            Some(0) => Ok(Membership::Free),
            Some(1) => Ok(Membership::Green),
            _ => Ok(Membership::Unknown),
        }
    }

    pub async fn user_membership_dates(&self) -> Result<(String, String), QqError> {
        let s = self.session_snapshot();
        if s.music_id.is_empty() || s.music_key.is_empty() {
            return Err(QqError::AuthRequired);
        }
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            identity: HashMap<String, Value>,
        }
        let resp: Resp = self
            .rpc("VipLogin.VipLoginInter", "vip_login_base", json!({}))
            .await?;
        Ok((
            membership_date(resp.identity.get("overdate")),
            membership_date(resp.identity.get("HugeVipEnd")),
        ))
    }

    pub async fn user_membership_expiry(&self, level: Membership) -> Result<String, QqError> {
        if level != Membership::Green && level != Membership::Super {
            return Ok(String::new());
        }
        let (green, super_date) = self.user_membership_dates().await?;
        Ok(if level == Membership::Super {
            super_date
        } else {
            green
        })
    }
}

fn library_playlist(o: &Map<String, Value>) -> Playlist {
    let mut p = Playlist {
        id: number(o, &["tid", "dissid", "id"]),
        name: text(o, &["dirName", "title", "dissname", "name"]),
        cover_url: text(
            o,
            &[
                "bigpicUrl",
                "picUrl",
                "picurl",
                "coverUrl",
                "logo",
                "albumPicUrl",
            ],
        ),
        description: text(o, &["desc"]),
        track_count: number(o, &["songNum", "songnum", "song_cnt"]) as i32,
        play_count: number(o, &["play_cnt", "playCount"]) as f64,
        ..Default::default()
    };
    p.creator.user_id = number(o, &["uin"]);
    p.creator.nickname = text(o, &["nick", "nickname"]);
    if number(o, &["dirId", "dirid"]) == 201 {
        p.special_type = 5;
    }
    if number(o, &["dirShow", "dir_show"]) == 2 {
        p.privacy = 10;
    }
    p
}

fn library_more(o: &Map<String, Value>) -> bool {
    number(o, &["hasmore"]) == 1
        || o.get("hasmore")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
}

fn validate_playlist_name(name: &str) -> Result<(), QqError> {
    if name.trim().is_empty() || name.chars().count() > 20 {
        return Err(QqError::Message("歌单名称应为 1–20 个字符".into()));
    }
    if name.chars().any(char::is_control) {
        return Err(QqError::Message("歌单名称含无效字符".into()));
    }
    Ok(())
}

pub fn membership_date(raw: Option<&Value>) -> String {
    let Some(val) = raw else {
        return String::new();
    };
    if let Some(s) = val.as_str() {
        if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
            if d.year() > 1970 {
                return d.format("%Y-%m-%d").to_string();
            }
            return String::new();
        }
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
            if dt.date().year() > 1970 {
                return dt.date().format("%Y-%m-%d").to_string();
            }
            return String::new();
        }
        return String::new();
    }
    if let Some(secs) = parse_number(Some(val)) {
        if secs <= 0 {
            return String::new();
        }
        let cst = FixedOffset::east_opt(8 * 3600).unwrap();
        if let Some(dt) = cst.timestamp_opt(secs, 0).single() {
            let y = dt.year();
            if (1971..=9999).contains(&y) {
                return dt.format("%Y-%m-%d").to_string();
            }
        }
    }
    String::new()
}
