use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lilt_core::{
    Album, AlbumProfile, Artist, ArtistProfile, HotSearchItem, Playlist, SearchResult,
    SearchSource as CoreSearchSource, SearchType, Suggestions, Track,
};
use rand::RngCore;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::Method;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::client::QqMusicClient;
use crate::error::{ProtocolError, QqError, SearchFilterError};
use crate::models::{
    album_cover, artist_cover, normalize_playlist_cover, number, obj, objects, parse_date_ms,
    parse_track, text, Session,
};
use crate::search_gate::SearchGate;

pub const HOT_SEARCH_LIFETIME: Duration = Duration::from_secs(5 * 60);
pub const HOT_SEARCH_MODULE: &str = "tencent_musicsoso_hotkey.HotkeyService";
pub const HOT_SEARCH_METHOD: &str = "GetHotkeyForQQMusicPC";

pub const SUGGESTION_LIFETIME: Duration = Duration::from_secs(30);
pub const SUGGESTION_CACHE_SIZE: usize = 64;
pub const SMARTBOX_PATH: &str = "/splcloud/fcgi-bin/smartbox_new.fcg";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QqSearchSource {
    Auto,
    Lite,
    Legacy,
    Desktop,
}

impl From<CoreSearchSource> for QqSearchSource {
    fn from(src: CoreSearchSource) -> Self {
        match src {
            CoreSearchSource::Auto => Self::Auto,
            CoreSearchSource::New => Self::Desktop,
            CoreSearchSource::Legacy => Self::Legacy,
        }
    }
}

impl From<QqSearchSource> for CoreSearchSource {
    fn from(src: QqSearchSource) -> Self {
        match src {
            QqSearchSource::Auto => Self::Auto,
            QqSearchSource::Desktop | QqSearchSource::Lite => Self::New,
            QqSearchSource::Legacy => Self::Legacy,
        }
    }
}

pub fn search_id() -> String {
    let mut b = [0u8; 18];
    rand::rng().fill_bytes(&mut b);
    for byte in &mut b {
        *byte = b'0' + (*byte % 10);
    }
    if b[0] == b'0' {
        b[0] = b'1';
    }
    String::from_utf8(b.to_vec()).unwrap()
}

pub fn legacy_search_supported(kind: SearchType) -> bool {
    matches!(
        kind,
        SearchType::Songs | SearchType::Albums | SearchType::Artists
    )
}

fn search_session_scope(s: &Session) -> String {
    if !s.valid() {
        return "anonymous".to_string();
    }
    let raw = format!("{}:{}:{}", s.music_id, s.login_type, s.music_key);
    let digest = Sha256::digest(raw.as_bytes());
    format!("account:{}", hex::encode(digest))
}

impl QqMusicClient {
    fn search_gate(&self, source: QqSearchSource, scope: &str) -> Arc<SearchGate> {
        let endpoint = if source == QqSearchSource::Legacy {
            "legacy"
        } else {
            "musicu"
        };
        let key = format!("{endpoint}:{scope}");
        let mut gates = self.search_gates.lock();
        if let Some(g) = gates.get(&key) {
            return Arc::clone(g);
        }
        let gate = Arc::new(SearchGate::new(self.config.search_gate_interval));
        gates.insert(key, Arc::clone(&gate));
        gate
    }

    pub async fn search_page(
        self: &Arc<Self>,
        query: &str,
        kind: SearchType,
        limit: usize,
        offset: usize,
        source: QqSearchSource,
    ) -> Result<SearchResult, QqError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(SearchResult::default());
        }
        if query.chars().count() > 60 {
            return Err(QqError::Message("qqmusic: search exceeds 60 characters".into()));
        }
        if !matches!(
            kind,
            SearchType::Songs
                | SearchType::Albums
                | SearchType::Artists
                | SearchType::Playlists
        ) {
            return Err(QqError::Unsupported);
        }
        if source == QqSearchSource::Legacy && !legacy_search_supported(kind) {
            return Err(QqError::Unsupported);
        }
        let limit = limit.clamp(1, 20);

        let fut = async {
            let mut session = self.active_session().await?;
            if !session.valid() {
                session = Session::default();
            }
            let scope = search_session_scope(&session);

            if source != QqSearchSource::Auto {
                return self
                    .search_call(source, query, kind, limit, offset, &session, &scope)
                    .await;
            }

            let mut candidates = vec![QqSearchSource::Desktop];
            if legacy_search_supported(kind) {
                candidates.push(QqSearchSource::Legacy);
            }
            let mut last_err = None;
            for candidate in candidates {
                match self
                    .search_call(candidate, query, kind, limit, offset, &session, &scope)
                    .await
                {
                    Ok(res) => return Ok(res),
                    Err(e) => {
                        if matches!(e, QqError::Cancelled) {
                            return Err(e);
                        }
                        last_err = Some(e);
                    }
                }
            }
            Err(last_err.unwrap_or_else(|| QqError::Message("search failed".into())))
        };

        tokio::time::timeout(Duration::from_secs(25), fut)
            .await
            .map_err(|_| QqError::Message("qqmusic: search timed out".into()))?
    }

    async fn search_call(
        self: &Arc<Self>,
        source: QqSearchSource,
        query: &str,
        kind: SearchType,
        limit: usize,
        offset: usize,
        session: &Session,
        scope: &str,
    ) -> Result<SearchResult, QqError> {
        let key = format!("{scope}:{source:?}:{kind:?}:{limit}:{offset}:{query:?}");
        let this = Arc::clone(self);
        let q = query.to_string();
        let sess = session.clone();
        let sc = scope.to_string();

        self.search_requests
            .do_with(key, move || async move {
                this.search_load(source, &q, kind, limit, offset, &sess, &sc)
                    .await
                    .map_err(Arc::new)
            })
            .await
            .map_err(|err| Arc::try_unwrap(err).unwrap_or_else(|shared| shared.clone_preservable()))
    }

    async fn search_load(
        &self,
        source: QqSearchSource,
        query: &str,
        kind: SearchType,
        limit: usize,
        offset: usize,
        session: &Session,
        scope: &str,
    ) -> Result<SearchResult, QqError> {
        let gate = self.search_gate(source, scope);
        loop {
            let delay = gate.reserve(Instant::now())?;
            if delay.is_zero() {
                break;
            }
            tokio::time::sleep(delay).await;
        }
        let res = if source == QqSearchSource::Legacy {
            self.search_legacy(query, kind, limit, offset, session).await
        } else {
            self.search_musicu(source, query, kind, limit, offset, session)
                .await
        };
        match res {
            Ok(mut result) => {
                gate.succeeded(Instant::now());
                result.source = source.into();
                Ok(result)
            }
            Err(err) => {
                if !matches!(err, QqError::Cancelled) {
                    gate.failed(Instant::now(), &err.to_string());
                }
                Err(err)
            }
        }
    }

    pub async fn search_musicu(
        &self,
        source: QqSearchSource,
        query: &str,
        kind: SearchType,
        limit: usize,
        offset: usize,
        s: &Session,
    ) -> Result<SearchResult, QqError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(SearchResult::default());
        }
        if query.chars().count() > 60 {
            return Err(QqError::Message("qqmusic: search exceeds 60 characters".into()));
        }
        let limit = limit.clamp(1, 20);
        let (mut code, mut key) = match kind {
            SearchType::Songs => (7, "item_song"),
            SearchType::Albums => (2, "item_album"),
            SearchType::Artists => (1, "singer"),
            SearchType::Playlists => (3, "item_songlist"),
            _ => return Err(QqError::Unsupported),
        };

        let mut comm = Map::new();
        let mut headers = HashMap::new();
        let mut method = "DoSearchForQQMusicLite";

        if source == QqSearchSource::Desktop {
            method = "DoSearchForQQMusicDesktop";
            comm.insert("ct".into(), Value::from(11));
            comm.insert("cv".into(), Value::from(0));
            comm.insert("uin".into(), Value::from("0"));
            comm.insert("format".into(), Value::from("json"));
            headers.insert("Cookie".into(), "tmeLoginType=-1".into());
            headers.insert("User-Agent".into(), "Mozilla/5.0".into());
            if kind == SearchType::Songs {
                code = 0;
            }
        } else {
            comm.insert("ct".into(), Value::from(11));
            comm.insert("cv".into(), Value::from("1003006"));
            comm.insert("v".into(), Value::from("1003006"));
            comm.insert("tmeAppID".into(), Value::from("qqmusiclight"));
            comm.insert("nettype".into(), Value::from("NETWORK_WIFI"));
            comm.insert("udid".into(), Value::from("0"));
            comm.insert("uid".into(), Value::from("0"));
            headers.insert("Cookie".into(), "tmeLoginType=-1".into());
            headers.insert("User-Agent".into(), "okhttp/3.14.9".into());
        }

        if s.valid() {
            comm.clear();
            let ct_val = if source == QqSearchSource::Desktop || kind == SearchType::Playlists {
                11
            } else {
                24
            };
            comm.insert("ct".into(), Value::from(ct_val));
            comm.insert("cv".into(), Value::from(0));
            comm.insert("uin".into(), Value::from(s.music_id.as_str()));
            comm.insert("qq".into(), Value::from(s.music_id.as_str()));
            comm.insert("authst".into(), Value::from(s.music_key.as_str()));
            comm.insert("tmeLoginType".into(), Value::from(s.login_type));
            comm.insert("format".into(), Value::from("json"));
            headers.clear();
            headers.insert("Cookie".into(), s.cookie_header());
            if kind == SearchType::Songs {
                code = 0;
            }
        }

        let mut param = Map::new();
        param.insert("query".into(), Value::from(query));
        param.insert("search_type".into(), Value::from(code));
        param.insert("num_per_page".into(), Value::from(limit));
        param.insert("page_num".into(), Value::from(offset / limit + 1));
        if source != QqSearchSource::Desktop {
            param.insert("search_id".into(), Value::from(search_id()));
            param.insert("remoteplace".into(), Value::from("search.android.keyboard"));
            param.insert("highlight".into(), Value::from(0));
            param.insert("nqc_flag".into(), Value::from(0));
            param.insert("page_id".into(), Value::from(1));
            param.insert("grp".into(), Value::from(1));
        }

        let data_val = self
            .rpc_with_comm(
                "music.search.SearchCgiService",
                method,
                Value::Object(param),
                Some(comm),
                Some(&headers),
            )
            .await?;
        let data = data_val
            .as_object()
            .ok_or_else(|| QqError::Message("qqmusic: malformed search response".into()))?;
        if let Some(raw_code) = data.get("code") {
            let code = raw_code
                .as_i64()
                .ok_or_else(|| QqError::Message("qqmusic: invalid search status".into()))?;
            if code != 0 {
                return Err(QqError::Protocol(ProtocolError {
                    global_code: 0,
                    code,
                    module: "music.search.SearchCgiService".into(),
                    method: method.into(),
                }));
            }
        }

        let body = obj(data.get("body"))
            .ok_or_else(|| QqError::Message("qqmusic: malformed search response".into()))?;
        let meta = obj(data.get("meta"))
            .ok_or_else(|| QqError::Message("qqmusic: malformed search response".into()))?;
        if source == QqSearchSource::Desktop {
            key = match kind {
                SearchType::Songs => "song",
                SearchType::Artists => "singer",
                SearchType::Albums => "album",
                SearchType::Playlists => "songlist",
                _ => key,
            };
        }

        let mut raw_entries = body.get(key);
        if source == QqSearchSource::Desktop {
            raw_entries = obj(raw_entries).and_then(|m| m.get("list"));
        }
        let arr = raw_entries
            .and_then(|v| v.as_array())
            .ok_or_else(|| QqError::Message("qqmusic: malformed search response".into()))?;
        let mut entries = Vec::with_capacity(arr.len());
        for item in arr {
            let m = item
                .as_object()
                .ok_or_else(|| QqError::Message("qqmusic: malformed search entry".into()))?;
            entries.push(m);
        }

        let is_filter = number(meta, &["is_filter"]);
        if entries.is_empty() && is_filter < 0 {
            return Err(QqError::SearchFilter(SearchFilterError { filter: is_filter }));
        }

        let total = number(meta, &["sum"]).max(0) as usize;
        let mut res = self.decode_search_entries(&entries, kind, total, source, limit, offset);
        if kind == SearchType::Playlists {
            let next_page = number(meta, &["nextpage"]) as i32;
            res.next_page = if entries.is_empty() || next_page <= 0 {
                -1
            } else {
                next_page
            };
        }
        Ok(res)
    }

    pub async fn search_legacy(
        &self,
        query: &str,
        kind: SearchType,
        limit: usize,
        offset: usize,
        s: &Session,
    ) -> Result<SearchResult, QqError> {
        if !legacy_search_supported(kind) {
            return Err(QqError::Unsupported);
        }
        let (code, key) = match kind {
            SearchType::Albums => ("8", "album"),
            SearchType::Artists => ("9", "singer"),
            _ => ("0", "song"),
        };
        let mut url = url::Url::parse(&format!(
            "{}/soso/fcgi-bin/client_search_cp",
            self.config.cgi_base
        ))
        .map_err(|e| QqError::Message(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("p", &(offset / limit + 1).to_string())
            .append_pair("n", &limit.to_string())
            .append_pair("w", query)
            .append_pair("t", code)
            .append_pair("format", "json")
            .append_pair("cr", "1")
            .append_pair("new_json", "1");

        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::REFERER,
            HeaderValue::from_static("https://y.qq.com/"),
        );
        headers.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0"),
        );
        if s.valid() {
            if let Ok(hv) = HeaderValue::from_str(&s.cookie_header()) {
                headers.insert(reqwest::header::COOKIE, hv);
            }
        }

        let b = self
            .read_http(Method::GET, url.as_str(), headers, None, None)
            .await?;

        #[derive(serde::Deserialize)]
        struct LegacyReply {
            code: Option<i64>,
            #[serde(default)]
            subcode: i64,
            #[serde(default)]
            data: Option<Map<String, Value>>,
        }
        let reply: LegacyReply = serde_json::from_slice(&b)
            .map_err(|_| QqError::Message("qqmusic: malformed legacy search response".into()))?;
        let Some(reply_code) = reply.code else {
            return Err(QqError::Message(
                "qqmusic: malformed legacy search response".into(),
            ));
        };
        if reply_code != 0 || reply.subcode != 0 {
            let c = if reply_code != 0 {
                reply_code
            } else {
                reply.subcode
            };
            return Err(QqError::Protocol(ProtocolError {
                global_code: 0,
                code: c,
                module: "legacy.search".into(),
                method: "client_search_cp".into(),
            }));
        }
        let data = reply
            .data
            .ok_or_else(|| QqError::Message("qqmusic: malformed legacy search list".into()))?;
        let section = obj(data.get(key))
            .ok_or_else(|| QqError::Message("qqmusic: malformed legacy search list".into()))?;
        let arr = section
            .get("list")
            .and_then(|v| v.as_array())
            .ok_or_else(|| QqError::Message("qqmusic: malformed legacy search list".into()))?;
        let mut entries = Vec::with_capacity(arr.len());
        for item in arr {
            let m = item
                .as_object()
                .ok_or_else(|| QqError::Message("qqmusic: malformed legacy search entry".into()))?;
            entries.push(m);
        }
        let total = number(section, &["totalnum"]).max(0) as usize;
        if offset > 0 && total == 0 && entries.is_empty() {
            return Err(QqError::Message(
                "qqmusic: legacy search lost its pagination total".into(),
            ));
        }
        Ok(self.decode_search_entries(&entries, kind, total, QqSearchSource::Legacy, limit, offset))
    }

    fn decode_search_entries(
        &self,
        entries: &[&Map<String, Value>],
        kind: SearchType,
        total: usize,
        source: QqSearchSource,
        limit: usize,
        offset: usize,
    ) -> SearchResult {
        let mut result = SearchResult {
            total,
            source: source.into(),
            next_offset: if entries.is_empty() {
                offset
            } else {
                offset + limit
            },
            ..Default::default()
        };

        match kind {
            SearchType::Songs => {
                result.songs = self.search_tracks(entries);
            }
            SearchType::Albums => {
                for &o in entries {
                    let album = crate::models::parse_album(o);
                    if album.id <= 0 || album.mid.is_empty() {
                        continue;
                    }
                    self.registry.put_album(album.clone());
                    let mut p = AlbumProfile {
                        album,
                        size: number(o, &["song_count"]) as i32,
                        ..Default::default()
                    };
                    let pic = text(o, &["albumPic"]);
                    if !pic.is_empty() {
                        p.album.pic_url = pic;
                    }
                    p.publish_time = parse_date_ms(&text(o, &["publicTime"]));
                    for a_obj in objects(o, &["singer", "singer_list"]) {
                        let a = crate::models::parse_artist(a_obj);
                        self.registry.put_artist(a.clone());
                        p.artists.push(a);
                    }
                    result.albums.push(p);
                }
            }
            SearchType::Artists => {
                for &o in entries {
                    let a = crate::models::parse_artist(o);
                    if a.id <= 0 || a.mid.is_empty() {
                        continue;
                    }
                    self.registry.put_artist(a.clone());
                    let mut pic = text(o, &["singerPic"]);
                    if pic.is_empty() {
                        pic = artist_cover(&a.mid);
                    }
                    result.artists.push(ArtistProfile {
                        artist: a,
                        avatar: pic.clone(),
                        pic_url: pic,
                        music_size: number(o, &["songNum"]) as i32,
                        album_size: number(o, &["albumNum"]) as i32,
                        ..Default::default()
                    });
                }
            }
            SearchType::Playlists => {
                let mut seen = HashSet::with_capacity(entries.len());
                for &o in entries {
                    let id = number(o, &["dissid", "docid"]);
                    let name = text(o, &["dissname", "name"]).trim().to_string();
                    if id <= 0 || name.is_empty() || !seen.insert(id) {
                        continue;
                    }
                    let cover = normalize_playlist_cover(&text(o, &["imgurl", "picurl", "logo"]));
                    let mut pl = Playlist {
                        id,
                        name,
                        cover_url: cover.clone(),
                        pic_url: cover,
                        description: text(o, &["introduction"]).trim().to_string(),
                        play_count: number(o, &["listennum"]) as f64,
                        track_count: number(o, &["song_count"]) as i32,
                        ..Default::default()
                    };
                    if let Some(creator) = obj(o.get("creator")) {
                        pl.creator.nickname = text(creator, &["name"]).trim().to_string();
                    }
                    result.playlists.push(pl);
                }
            }
            _ => {}
        }
        result
    }

    pub fn search_tracks(&self, entries: &[&Map<String, Value>]) -> Vec<Track> {
        let mut tracks = Vec::with_capacity(entries.len());
        for &entry in entries {
            let mut t = parse_track(entry);
            if t.id <= 0 || t.mid.is_empty() {
                continue;
            }
            t.needs_details = t.media_mid.is_empty();
            if t.needs_details {
                if let Some(old) = self.registry.known_track(t.id) {
                    if old.mid == t.mid && !old.media_mid.is_empty() {
                        t.media_mid = old.media_mid;
                        if t.duration_ms <= 0 {
                            t.duration_ms = old.duration_ms;
                        }
                        if t.name.is_empty() {
                            t.name = old.name;
                        }
                        if t.artists.is_empty() {
                            t.artists = old.artists;
                        }
                        if t.album.id == 0 {
                            t.album = old.album;
                        }
                        if t.size128 == 0 {
                            t.size128 = old.size128;
                        }
                        if t.size320 == 0 {
                            t.size320 = old.size320;
                        }
                        if t.size_hires == 0 {
                            t.size_hires = old.size_hires;
                        }
                        if t.size_flac == 0 {
                            t.size_flac = old.size_flac;
                        }
                        if t.volume.is_none() {
                            t.volume = old.volume;
                        }
                        t.needs_details = false;
                    }
                }
            }
            self.registry.remember_tracks(std::slice::from_ref(&t));
            tracks.push(t);
        }
        tracks
    }

    pub async fn hot_searches(self: &Arc<Self>) -> Result<Vec<HotSearchItem>, QqError> {
        if let Some(cached) = self.get_hot_search_cache(Instant::now()) {
            return Ok(cached);
        }
        let this = Arc::clone(self);
        self.hot_search_requests
            .do_with("pc".to_string(), move || async move {
                if let Some(cached) = this.get_hot_search_cache(Instant::now()) {
                    return Ok(cached);
                }
                let mut comm = Map::new();
                comm.insert("format".into(), Value::from("json"));
                comm.insert("ct".into(), Value::from(24));
                comm.insert("cv".into(), Value::from(0));
                let val = this
                    .rpc_with_session(
                        &Session::default(),
                        HOT_SEARCH_MODULE,
                        HOT_SEARCH_METHOD,
                        json!({}),
                        Some(comm),
                        None,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                let items = decode_hot_searches(&val).map_err(|e| e.to_string())?;
                this.put_hot_search_cache(&items, Instant::now());
                Ok(items)
            })
            .await
            .map_err(QqError::Message)
    }

    fn get_hot_search_cache(&self, now: Instant) -> Option<Vec<HotSearchItem>> {
        let guard = self.hot_search_cache.lock();
        let entry = guard.as_ref()?;
        if entry.items.is_empty() || now.duration_since(entry.at) >= HOT_SEARCH_LIFETIME {
            return None;
        }
        Some(entry.items.clone())
    }

    fn put_hot_search_cache(&self, items: &[HotSearchItem], now: Instant) {
        *self.hot_search_cache.lock() = Some(crate::client::HotSearchCache {
            items: items.to_vec(),
            at: now,
        });
    }

    pub async fn search_suggest(self: &Arc<Self>, query: &str) -> Result<Suggestions, QqError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Suggestions::default());
        }
        if query.chars().count() > 60 {
            return Err(QqError::Message(
                "qqmusic: suggestion exceeds 60 characters".into(),
            ));
        }
        if let Some(cached) = self.get_suggest_cache(query, Instant::now()) {
            return Ok(cached);
        }
        let this = Arc::clone(self);
        let q = query.to_string();
        self.suggest_requests
            .do_with(q.clone(), move || async move {
                if let Some(cached) = this.get_suggest_cache(&q, Instant::now()) {
                    return Ok(cached);
                }
                let result = this.fetch_suggestions(&q).await.map_err(|e| e.to_string())?;
                this.put_suggest_cache(&q, result.clone(), Instant::now());
                Ok(result)
            })
            .await
            .map_err(QqError::Message)
    }

    pub fn get_suggest_cache(&self, query: &str, now: Instant) -> Option<Suggestions> {
        let mut cache = self.suggest_cache.lock();
        let entry = cache.get(query)?;
        if now.duration_since(entry.at) >= SUGGESTION_LIFETIME {
            cache.remove(query);
            return None;
        }
        Some(entry.result.clone())
    }

    pub fn put_suggest_cache(&self, query: &str, result: Suggestions, now: Instant) {
        let mut cache = self.suggest_cache.lock();
        cache.retain(|_, v| now.duration_since(v.at) < SUGGESTION_LIFETIME);
        if !cache.contains_key(query) && cache.len() >= SUGGESTION_CACHE_SIZE {
            if let Some(oldest_key) = cache
                .iter()
                .min_by_key(|(_, v)| v.at)
                .map(|(k, _)| k.clone())
            {
                cache.remove(&oldest_key);
            }
        }
        cache.insert(
            query.to_string(),
            crate::client::SuggestionCacheEntry { result, at: now },
        );
    }

    async fn fetch_suggestions(&self, query: &str) -> Result<Suggestions, QqError> {
        let mut url = url::Url::parse(&format!("{}{}", self.config.cgi_base, SMARTBOX_PATH))
            .map_err(|e| QqError::Message(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("key", query)
            .append_pair("format", "json")
            .append_pair("inCharset", "utf-8")
            .append_pair("outCharset", "utf-8")
            .append_pair("platform", "yqq")
            .append_pair("needNewCode", "0");

        let mut headers = HeaderMap::new();
        headers.insert(
            HeaderName::from_static("user-agent"),
            HeaderValue::from_static("Mozilla/5.0"),
        );
        headers.insert(
            HeaderName::from_static("referer"),
            HeaderValue::from_static("https://y.qq.com/"),
        );
        let b = self
            .read_http(Method::GET, url.as_str(), headers, None, None)
            .await?;
        decode_suggestions(&b, &self.registry)
    }
}

pub fn decode_hot_searches(val: &Value) -> Result<Vec<HotSearchItem>, QqError> {
    let data = val
        .as_object()
        .ok_or_else(|| QqError::Message("qqmusic: missing hot search payload".into()))?;
    if let Some(raw_code) = data.get("ret_code") {
        let ret = raw_code
            .as_i64()
            .ok_or_else(|| QqError::Message("qqmusic: invalid hot search status".into()))?;
        if ret != 0 {
            return Err(QqError::Protocol(ProtocolError {
                global_code: 0,
                code: ret,
                module: HOT_SEARCH_MODULE.into(),
                method: HOT_SEARCH_METHOD.into(),
            }));
        }
    }
    let Some(raw) = data.get("vec_hotkey") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let entries = raw
        .as_array()
        .ok_or_else(|| QqError::Message("qqmusic: malformed hot search list".into()))?;
    let mut seen = HashSet::with_capacity(entries.len());
    let mut items = Vec::with_capacity(entries.len());
    for entry_val in entries {
        let Some(entry) = entry_val.as_object() else {
            continue;
        };
        let q = text(entry, &["query", "title"]).trim().to_string();
        if q.is_empty() || !seen.insert(q.clone()) {
            continue;
        }
        let mut title = text(entry, &["title"]).trim().to_string();
        if title.is_empty() {
            title = q.clone();
        }
        let mut cover = text(entry, &["cover_pic_url"]).trim().to_string();
        if let Some(rest) = cover.strip_prefix("http://") {
            cover = format!("https://{rest}");
        }
        items.push(HotSearchItem {
            query: q,
            title,
            description: text(entry, &["description"]).trim().to_string(),
            cover_url: cover,
            direct_id: number(entry, &["direct_id"]),
            score: number(entry, &["score"]),
            kind: number(entry, &["kind"]) as i32,
        });
    }
    Ok(items)
}

pub fn decode_suggestions(
    b: &[u8],
    registry: &crate::registry::MediaRegistry,
) -> Result<Suggestions, QqError> {
    #[derive(serde::Deserialize)]
    struct Resp {
        code: Option<i64>,
        #[serde(default)]
        subcode: i64,
        data: Option<Value>,
    }
    let resp: Resp = serde_json::from_slice(b)
        .map_err(|e| QqError::Message(format!("qqmusic: malformed smartbox response: {e}")))?;
    let Some(code) = resp.code else {
        return Err(QqError::Message("qqmusic: missing smartbox status".into()));
    };
    if code != 0 || resp.subcode != 0 {
        let c = if code != 0 { code } else { resp.subcode };
        return Err(QqError::Protocol(ProtocolError {
            global_code: 0,
            code: c,
            module: "cgi".into(),
            method: SMARTBOX_PATH.into(),
        }));
    }
    let data = resp
        .data
        .as_ref()
        .and_then(|v| v.as_object())
        .ok_or_else(|| QqError::Message("qqmusic: missing smartbox candidates".into()))?;

    struct Group {
        kind: &'static str,
        order: i64,
        items: Vec<Map<String, Value>>,
    }

    let mut groups = Vec::with_capacity(3);
    for (i, (field, kind)) in [
        ("song", "songs"),
        ("singer", "artists"),
        ("album", "albums"),
    ]
    .iter()
    .enumerate()
    {
        let Some(raw) = data.get(*field) else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        let Some(cand_obj) = raw.as_object() else {
            return Err(QqError::Message(format!(
                "qqmusic: malformed smartbox {field} candidates"
            )));
        };
        let order = cand_obj
            .get("order")
            .and_then(|v| v.as_i64())
            .unwrap_or(100 + i as i64);
        let items_val = cand_obj.get("itemlist");
        let items: Vec<Map<String, Value>> = match items_val {
            Some(Value::Array(arr)) => arr
                .iter()
                .filter_map(|v| v.as_object().cloned())
                .collect(),
            Some(Value::Null) | None => Vec::new(),
            _ => {
                return Err(QqError::Message(format!(
                    "qqmusic: malformed smartbox {field} candidates"
                )));
            }
        };
        groups.push(Group { kind, order, items });
    }
    groups.sort_by_key(|g| g.order);

    let mut result = Suggestions::default();
    for group in groups {
        let mut seen = HashSet::with_capacity(group.items.len());
        let mut added = false;
        for entry in &group.items {
            let id = number(entry, &["id", "docid"]);
            let mid = text(entry, &["mid"]).trim().to_string();
            let name = text(entry, &["name"]).trim().to_string();
            if name.is_empty()
                || (mid.is_empty() && id <= 0)
                || (group.kind != "songs" && (id <= 0 || mid.is_empty()))
            {
                continue;
            }
            let key = if !mid.is_empty() {
                mid.clone()
            } else {
                format!("id:{id}")
            };
            if !seen.insert(key) {
                continue;
            }
            added = true;
            let singer = text(entry, &["singer"]).trim().to_string();
            let artists = if singer.is_empty() {
                Vec::new()
            } else {
                vec![Artist {
                    name: singer,
                    ..Default::default()
                }]
            };
            match group.kind {
                "songs" => {
                    result.songs.push(Track {
                        id,
                        mid,
                        name,
                        artists,
                        ..Default::default()
                    });
                }
                "artists" => {
                    let artist = Artist { id, mid, name };
                    registry.put_artist(artist.clone());
                    result.artists.push(artist);
                }
                "albums" => {
                    let mut pic = text(entry, &["pic"]);
                    if pic.is_empty() {
                        pic = album_cover(&mid);
                    }
                    let album = Album {
                        id,
                        mid,
                        name,
                        pic_url: pic,
                    };
                    registry.put_album(album.clone());
                    result.albums.push(AlbumProfile {
                        album,
                        artists,
                        ..Default::default()
                    });
                }
                _ => {}
            }
        }
        if added {
            result.order.push(group.kind.to_string());
        }
    }
    Ok(result)
}

pub fn append_search_result(dest: &mut SearchResult, next: SearchResult) {
    dest.songs.extend(next.songs);
    dest.albums.extend(next.albums);
    dest.artists.extend(next.artists);
    if !next.playlists.is_empty() {
        let mut seen: HashSet<i64> = dest.playlists.iter().map(|p| p.id).collect();
        for pl in next.playlists {
            if pl.id > 0 && seen.insert(pl.id) {
                dest.playlists.push(pl);
            }
        }
    }
    dest.users.extend(next.users);
    dest.total = next.total;
    if next.source != CoreSearchSource::Auto {
        dest.source = next.source;
    }
    if next.next_offset > 0 {
        dest.next_offset = next.next_offset;
    }
    if next.next_page != 0 {
        dest.next_page = next.next_page;
    }
}
