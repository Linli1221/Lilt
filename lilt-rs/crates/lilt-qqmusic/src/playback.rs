use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use lilt_core::{
    is_lossless_level, AlbumProfile, ArtistProfile, CategoryGroup, CategoryInfo,
    CategoryPlaylistsPage, CommentsPage, FmMode, HotSearchItem, Loudness, LyricPayload,
    Membership, MusicApi, Playlist, Profile, QrCodeChallenge, QrLoginKind, QrLoginState,
    QrPollResult, Result as CoreResult, SearchResult, SearchSource, SearchType, SongShelf,
    SquareFeedPage, SquareTab, StreamInfo, Suggestions, Track, User,
};
use regex::Regex;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;
use url::Url;

use crate::auth_response::{QR_CONFIRMED, QR_EXPIRED, QR_SCANNED, QR_WAITING};
use crate::catalog::FM_DEFAULT;
use crate::client::QqMusicClient;
use crate::error::{QqError, StreamProbeError};
use crate::loudness::{decode_loudness_batch_partial, deduplicate_loudness_tracks};
use crate::models::{parse_track, USER_AGENT};
use crate::qrc::decode_qrc;
use crate::search::{search_id, QqSearchSource};
use crate::stream_format::{
    parse_content_range_total, read_flac_info, valid_stream_domain, FlacStreamInfo,
};

static LYRIC_TIME_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[\d{1,3}:\d{2}").unwrap());
static QRC_CONTENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)\bLyricContent="(.*?)"\s*/>"#).unwrap());
static YRC_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\[(\d+),(\d+)\]").unwrap());
static QRC_WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\((\d+),(\d+)\)").unwrap());

pub fn has_qrc(qrc: &str) -> bool {
    let content = if let Some(caps) = QRC_CONTENT_RE.captures(qrc) {
        caps.get(1)
            .map(|m| html_unescape_attr(m.as_str()))
            .unwrap_or_else(|| qrc.to_string())
    } else {
        qrc.to_string()
    };

    for raw in content.lines() {
        let raw = raw.trim();
        let Some(header) = YRC_LINE_RE.captures(raw) else {
            continue;
        };
        let header_len = header.get(0).unwrap().as_str().len();
        let body = &raw[header_len..];
        let mut at = 0usize;
        let mut has_text = false;
        for m in QRC_WORD_RE.find_iter(body) {
            if !body[at..m.start()].trim().is_empty() {
                has_text = true;
            }
            at = m.end();
        }
        if has_text && body[at..].trim().is_empty() {
            return true;
        }
    }
    false
}

fn html_unescape_attr(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

impl QqMusicClient {
    pub async fn track_for_playback(self: &Arc<Self>, id: i64) -> Result<Track, QqError> {
        if let Some(t) = self.registry.known_track(id) {
            if !t.mid.is_empty() && !t.needs_details {
                return Ok(t);
            }
        }
        self.song_detail(id).await
    }

    pub async fn song_url(self: &Arc<Self>, id: i64, level: &str) -> Result<StreamInfo, QqError> {
        if let Some(prompt) = self.session_refresh_error() {
            return Err(prompt);
        }
        let mut t = match self.track_for_playback(id).await {
            Ok(track) => track,
            Err(e) => {
                if let Some(prompt) = self.session_refresh_error() {
                    return Err(prompt);
                }
                return Err(e);
            }
        };

        if level == "hires" && !self.session_snapshot().music_key.is_empty() && t.size_hires == 0 {
            let tracks = match self.song_details(&[id]).await {
                Ok(v) => v,
                Err(e) => {
                    if let Some(prompt) = self.session_refresh_error() {
                        return Err(prompt);
                    }
                    return Err(e);
                }
            };
            if let Some(first) = tracks.into_iter().next() {
                t = first;
            }
        }

        struct Quality {
            prefix: &'static str,
            extension: &'static str,
            level: &'static str,
            size: i64,
        }
        let mut qualities = vec![Quality {
            prefix: "M500",
            extension: "mp3",
            level: "standard",
            size: t.size128,
        }];
        if !self.session_snapshot().music_key.is_empty() {
            if is_lossless_level(level) {
                qualities.insert(
                    0,
                    Quality {
                        prefix: "M800",
                        extension: "mp3",
                        level: "exhigh",
                        size: t.size320,
                    },
                );
                qualities.insert(
                    0,
                    Quality {
                        prefix: "F000",
                        extension: "flac",
                        level: "lossless",
                        size: t.size_flac,
                    },
                );
                if level == "hires" {
                    qualities.insert(
                        0,
                        Quality {
                            prefix: "RS01",
                            extension: "flac",
                            level: "hires",
                            size: t.size_hires,
                        },
                    );
                }
            } else if level == "higher" || level == "exhigh" {
                qualities.insert(
                    0,
                    Quality {
                        prefix: "M800",
                        extension: "mp3",
                        level: "exhigh",
                        size: t.size320,
                    },
                );
            }
        }

        let media = if t.media_mid.is_empty() {
            t.mid.as_str()
        } else {
            t.media_mid.as_str()
        };
        let guid = search_id();

        #[derive(Deserialize)]
        struct MidUrlEntry {
            #[serde(default)]
            songmid: String,
            #[serde(default)]
            purl: String,
        }
        #[derive(Deserialize)]
        struct VkeyData {
            #[serde(default)]
            sip: Vec<String>,
            #[serde(default)]
            midurlinfo: Vec<MidUrlEntry>,
        }

        for q in &qualities {
            let s = self.session_snapshot();
            let filename = format!("{}{}{}.{}", q.prefix, t.mid, media, q.extension);
            let mut param = Map::new();
            param.insert("filename".into(), json!([filename]));
            param.insert("guid".into(), json!(guid));
            param.insert("songmid".into(), json!([t.mid]));
            param.insert("songtype".into(), json!([0]));
            param.insert("uin".into(), json!(s.music_id));

            let (module, method) = if s.music_key.is_empty() || q.level == "hires" {
                if s.music_key.is_empty() {
                    param.insert("uin".into(), json!("0"));
                }
                param.insert("loginflag".into(), json!(1));
                param.insert("platform".into(), json!("20"));
                ("vkey.GetVkeyServer", "CgiGetVkey")
            } else {
                param.insert("ctx".into(), json!(0));
                ("music.vkey.GetVkey", "UrlGetVkey")
            };

            let val = match self
                .rpc_with_comm(module, method, Value::Object(param), None, None)
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    if let Some(prompt) = self.session_refresh_error() {
                        return Err(prompt);
                    }
                    if q.level == "hires" && matches!(e, QqError::Protocol(_)) {
                        continue;
                    }
                    return Err(e);
                }
            };
            let data: VkeyData = serde_json::from_value(val)?;

            for entry in data.midurlinfo {
                if (!entry.songmid.is_empty() && entry.songmid != t.mid) || entry.purl.is_empty() {
                    continue;
                }
                let is_abs = entry.purl.starts_with("http://") || entry.purl.starts_with("https://");
                let has_host = is_abs || entry.purl.starts_with("//");
                if q.level == "hires" {
                    let base = entry.purl.split('?').next().unwrap_or("");
                    let file_name = base.rsplit('/').next().unwrap_or("");
                    if is_abs || has_host || !file_name.starts_with("RS01") {
                        continue;
                    }
                } else if is_abs || has_host {
                    if !is_abs || !valid_stream_domain(&entry.purl) {
                        continue;
                    }
                }

                let stream_url = if is_abs {
                    entry.purl.clone()
                } else {
                    let mut domain = data
                        .sip
                        .iter()
                        .find(|sip| {
                            valid_stream_domain(sip)
                                && !sip.to_ascii_lowercase().starts_with("http://ws")
                        })
                        .cloned()
                        .unwrap_or_default();
                    if domain.is_empty() {
                        domain = data
                            .sip
                            .iter()
                            .find(|sip| valid_stream_domain(sip))
                            .cloned()
                            .unwrap_or_default();
                    }
                    if domain.is_empty() {
                        domain = self.select_stream_domain(&guid, &entry.purl).await;
                    }
                    let base = Url::parse(&domain).map_err(|e| QqError::Message(e.to_string()))?;
                    let resolved = base
                        .join(&entry.purl)
                        .map_err(|e| QqError::Message(e.to_string()))?;
                    let resolved_str = resolved.to_string();
                    if !valid_stream_domain(&resolved_str) {
                        continue;
                    }
                    resolved_str
                };

                let mut size = q.size;
                if q.level == "hires" {
                    match self.inspect_flac_stream(&stream_url).await {
                        Ok((info, actual_size)) => {
                            if info.bits_per_sample < 24 || info.sample_rate < 44100 {
                                continue;
                            }
                            if actual_size > 0 {
                                size = actual_size;
                            }
                        }
                        Err(QqError::Unavailable) => continue,
                        Err(e) => return Err(e),
                    }
                }

                let (gain, peak) = t.volume.map(|v| (v.gain, v.peak)).unwrap_or((0.0, 0.0));
                return Ok(StreamInfo {
                    url: stream_url,
                    size,
                    format: q.extension.to_string(),
                    level: q.level.to_string(),
                    gain,
                    peak,
                });
            }
        }

        Err(QqError::Unavailable)
    }

    pub async fn inspect_flac_stream(
        &self,
        raw_url: &str,
    ) -> Result<(FlacStreamInfo, i64), QqError> {
        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::RANGE,
            HeaderValue::from_static("bytes=0-65535"),
        );
        headers.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static(USER_AGENT),
        );
        let res = self
            .config
            .transport
            .send(Method::GET, raw_url, headers, None, true, None)
            .await
            .map_err(|e| {
                QqError::StreamProbe(StreamProbeError {
                    cause: Box::new(e),
                })
            })?;

        if res.status != 200 && res.status != 206 {
            return Err(QqError::Unavailable);
        }
        let size = if res.status == 200 {
            res.headers
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(res.body.len() as i64)
                .max(0)
        } else {
            res.headers
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .map(parse_content_range_total)
                .unwrap_or(0)
        };
        let slice = &res.body[..res.body.len().min(65536)];
        let info = read_flac_info(slice)?;
        Ok((info, size))
    }

    async fn stream_responds(&self, domain: &str, purl: &str) -> bool {
        let Ok(base) = Url::parse(domain) else {
            return false;
        };
        if purl.starts_with("http://") || purl.starts_with("https://") || purl.starts_with("//") {
            return false;
        }
        let Ok(target) = base.join(purl) else {
            return false;
        };
        let target_str = target.to_string();
        if !valid_stream_domain(&target_str) {
            return false;
        }
        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::RANGE,
            HeaderValue::from_static("bytes=0-0"),
        );
        headers.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static(USER_AGENT),
        );
        match self
            .config
            .transport
            .send(Method::GET, &target_str, headers, None, true, None)
            .await
        {
            Ok(res) => res.status == 200 || res.status == 206,
            Err(_) => false,
        }
    }

    async fn select_stream_domain(&self, guid: &str, purl: &str) -> String {
        const PREFERRED: &str = "http://sjy6.stream.qqmusic.qq.com/";
        if self.stream_responds(PREFERRED, purl).await {
            return PREFERRED.to_string();
        }
        #[derive(Deserialize)]
        struct Dispatch {
            #[serde(default)]
            sip: Vec<String>,
        }
        if let Ok(d) = self
            .rpc::<Dispatch>(
                "music.audioCdnDispatch.cdnDispatch",
                "GetCdnDispatch",
                json!({"guid": guid, "uid": "0", "use_new_domain": 1, "use_ipv6": 1}),
            )
            .await
        {
            for sip in d.sip {
                if valid_stream_domain(&sip) && self.stream_responds(&sip, purl).await {
                    return sip;
                }
            }
        }
        "http://dl.stream.qqmusic.qq.com/".to_string()
    }

    pub async fn lyrics(self: &Arc<Self>, id: i64) -> Result<LyricPayload, QqError> {
        let t = self.track_for_playback(id).await?;
        if let Ok(payload) = self.play_lyrics(&t.mid).await {
            return Ok(payload);
        }
        self.legacy_lyrics(&t).await
    }

    async fn play_lyrics(&self, mid: &str) -> Result<LyricPayload, QqError> {
        let (comm, headers) = if self.session_snapshot().valid() {
            (None, None)
        } else {
            let mut c = Map::new();
            c.insert("ct".into(), json!(24));
            c.insert("cv".into(), json!(0));
            c.insert("uin".into(), json!("0"));
            c.insert("format".into(), json!("json"));
            let mut h = HashMap::new();
            h.insert("Cookie".into(), String::new());
            h.insert("User-Agent".into(), "Mozilla/5.0".into());
            (Some(c), Some(h))
        };

        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            lyric: String,
            #[serde(default)]
            trans: String,
        }
        let val = self
            .rpc_with_comm(
                "music.musichallSong.PlayLyricInfo",
                "GetPlayLyricInfo",
                json!({
                    "songMID": mid,
                    "crypt": 1,
                    "ct": 24,
                    "cv": 0,
                    "lver": 0,
                    "qrc": 1,
                    "trans": 1,
                    "roma": 0,
                }),
                comm,
                headers.as_ref(),
            )
            .await?;
        let data: Resp = serde_json::from_value(val)?;
        let original = decode_qrc(&data.lyric)?;
        let (lrc, qrc) = if has_qrc(&original) {
            (String::new(), original)
        } else if LYRIC_TIME_TAG_RE.is_match(&original) {
            (original, String::new())
        } else {
            return Err(QqError::Message("qqmusic: missing readable lyrics".into()));
        };

        let mut translation = match decode_qrc(&data.trans) {
            Ok(tr) if tr.is_empty() || LYRIC_TIME_TAG_RE.is_match(&tr) => tr,
            _ => self.lyric_translation(mid).await,
        };
        if translation.is_empty() && !data.trans.is_empty() {
            // If trans was non-empty & failed/untimed, lyric_translation already tried.
        } else if translation.is_empty() {
            // Empty trans from crypt=1: match Go (only fallback when err != nil || translation != "" && !lyricTimeTag).
            let _ = &mut translation;
        }
        Ok(LyricPayload {
            lrc,
            translation,
            word_timed: qrc,
        })
    }

    async fn legacy_lyrics(&self, t: &Track) -> Result<LyricPayload, QqError> {
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            lyric: String,
            #[serde(default)]
            trans: String,
        }
        let pcachetime = t.id.to_string();
        let raw = self
            .cgi(
                "/lyric/fcgi-bin/fcg_query_lyric_new.fcg",
                &[("songmid", &t.mid), ("pcachetime", &pcachetime)],
            )
            .await?;
        let data: Resp = serde_json::from_value(Value::Object(raw))?;
        let decode_b64 = |s: &str| -> Result<String, QqError> {
            if s.is_empty() {
                return Ok(String::new());
            }
            let bytes = BASE64
                .decode(s)
                .map_err(|e| QqError::Message(format!("qqmusic: malformed lyric encoding: {e}")))?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        };
        let lrc = decode_b64(&data.lyric)?;
        let mut translation = decode_b64(&data.trans)?;
        if data.trans.is_empty() {
            translation = self.lyric_translation(&t.mid).await;
        }
        Ok(LyricPayload {
            lrc,
            translation,
            word_timed: String::new(),
        })
    }

    async fn lyric_translation(&self, mid: &str) -> String {
        let mut comm = Map::new();
        comm.insert("ct".into(), json!(11));
        comm.insert("cv".into(), json!("1003006"));
        comm.insert("v".into(), json!("1003006"));
        comm.insert("tmeAppID".into(), json!("qqmusiclight"));
        comm.insert("nettype".into(), json!("NETWORK_WIFI"));
        comm.insert("udid".into(), json!("0"));
        comm.insert("uid".into(), json!("0"));
        let mut headers = HashMap::new();
        headers.insert("Cookie".into(), "tmeLoginType=-1".into());
        headers.insert("User-Agent".into(), "okhttp/3.14.9".into());

        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            trans: String,
        }
        let Ok(val) = self
            .rpc_with_comm(
                "music.musichallSong.PlayLyricInfo",
                "GetPlayLyricInfo",
                json!({
                    "songMID": mid,
                    "songName": "",
                    "singerName": "",
                    "albumName": "",
                    "interval": 0,
                    "crypt": 0,
                    "ct": 19,
                    "cv": 2111,
                    "lrc_t": 0,
                    "qrc": 0,
                    "qrc_t": 0,
                    "roma": 0,
                    "roma_t": 0,
                    "trans": 1,
                    "trans_t": 0,
                    "type": 0,
                }),
                Some(comm),
                Some(&headers),
            )
            .await
        else {
            return String::new();
        };
        let Ok(data) = serde_json::from_value::<Resp>(val) else {
            return String::new();
        };
        let Ok(bytes) = BASE64.decode(&data.trans) else {
            return String::new();
        };
        let Ok(s) = std::str::from_utf8(&bytes) else {
            return String::new();
        };
        if !LYRIC_TIME_TAG_RE.is_match(s) {
            return String::new();
        }
        s.to_string()
    }

    pub async fn song_loudness(&self, track: &Track) -> Result<Loudness, QqError> {
        let mut t = track.clone();
        if t.mid.is_empty() {
            if let Some(known) = self.registry.known_track(t.id) {
                t = known;
            }
        }
        let volumes = self.song_loudnesses(std::slice::from_ref(&t)).await?;
        if t.mid.is_empty() {
            if let Some(known) = self.registry.known_track(t.id) {
                t = known;
            }
        }
        Ok(volumes.get(&t.mid).copied().unwrap_or_default())
    }

    pub async fn song_loudnesses(
        &self,
        tracks: &[Track],
    ) -> Result<HashMap<String, Loudness>, QqError> {
        let (volumes, first_err) = self.song_loudnesses_partial(tracks).await;
        match first_err {
            Some(err) => Err(err),
            None => Ok(volumes),
        }
    }

    pub async fn song_loudnesses_partial(
        &self,
        tracks: &[Track],
    ) -> (HashMap<String, Loudness>, Option<QqError>) {
        let now = self.now_utc();
        let (mut volumes, missing) =
            deduplicate_loudness_tracks(tracks, &self.registry, &self.loudness_cache, now);

        let mut fetched = HashMap::new();
        let mut first_err: Option<QqError> = None;

        for batch in missing.chunks(30) {
            match self.fetch_song_loudnesses(batch).await {
                (batch_vols, batch_err) => {
                    for (mid, vol) in batch_vols {
                        volumes.insert(mid.clone(), vol);
                        fetched.insert(mid, vol);
                    }
                    if first_err.is_none() {
                        first_err = batch_err;
                    }
                }
            }
        }
        self.loudness_cache.put(&fetched, now);
        (volumes, first_err)
    }

    async fn fetch_song_loudnesses(
        &self,
        tracks: &[Track],
    ) -> (HashMap<String, Loudness>, Option<QqError>) {
        let mut payload = Map::new();
        payload.insert(
            "comm".into(),
            json!({"ct": 24, "cv": 0, "uin": "0", "format": "json"}),
        );
        for (i, track) in tracks.iter().enumerate() {
            let (method, param) = if track.mid.is_empty() {
                if track.id <= 0 {
                    return (
                        HashMap::new(),
                        Some(QqError::Message(
                            "qqmusic: song ID or MID missing for loudness".into(),
                        )),
                    );
                }
                ("get_song_detail", json!({"song_id": track.id}))
            } else {
                ("get_song_detail_yqq", json!({"song_mid": track.mid}))
            };
            payload.insert(
                format!("req_{i}"),
                json!({
                    "module": "music.pf_song_detail_svr",
                    "method": method,
                    "param": param,
                }),
            );
        }

        let body = match serde_json::to_vec(&Value::Object(payload)) {
            Ok(b) => b,
            Err(e) => return (HashMap::new(), Some(QqError::Json(e))),
        };

        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        headers.insert(
            reqwest::header::REFERER,
            HeaderValue::from_static("https://y.qq.com/"),
        );
        headers.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0"),
        );

        let resp_bytes = match self
            .read_http(
                Method::POST,
                &self.config.musicu_url,
                headers,
                Some(body),
                Some(Duration::from_secs(5)),
            )
            .await
        {
            Ok(b) => b,
            Err(e) => return (HashMap::new(), Some(e)),
        };

        decode_loudness_batch_partial(tracks, &resp_bytes, &self.registry)
    }

    pub async fn flush_loudness_cache(&self) {
        self.loudness_cache.flush().await;
    }

    /// Parses a raw track JSON object using the QQ track decoder (for queue restore tests, etc.).
    pub fn parse_track_value(&self, val: &Value) -> Option<Track> {
        val.as_object().map(parse_track)
    }
}

/// Newtype wrapper implementing `lilt_core::MusicApi` on `Arc<QqMusicClient>`.
#[derive(Clone)]
pub struct QqMusicApi {
    client: Arc<QqMusicClient>,
}

impl Default for QqMusicApi {
    fn default() -> Self {
        Self::new()
    }
}

impl QqMusicApi {
    pub fn new() -> Self {
        Self {
            client: Arc::new(QqMusicClient::new()),
        }
    }

    pub fn from_client(client: Arc<QqMusicClient>) -> Self {
        Self { client }
    }

    pub fn client(&self) -> &Arc<QqMusicClient> {
        &self.client
    }
}

#[async_trait]
impl MusicApi for QqMusicApi {
    async fn restore_session(&self) -> CoreResult<Option<Profile>> {
        let ok = self
            .client
            .restore_session()
            .await
            .map_err(lilt_core::LiltError::from)?;
        if !ok {
            return Ok(None);
        }
        self.client
            .account()
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn start_qr_login(&self, kind: QrLoginKind) -> CoreResult<QrCodeChallenge> {
        let (token, png_bytes) = match kind {
            QrLoginKind::Qq => self.client.qr_key().await,
            QrLoginKind::Wechat => self.client.wechat_qr_key().await,
        }
        .map_err(lilt_core::LiltError::from)?;
        Ok(QrCodeChallenge {
            token,
            kind,
            png_bytes,
        })
    }

    async fn poll_qr_login(&self, token: &str) -> CoreResult<QrPollResult> {
        let res = self
            .client
            .qr_check(token)
            .await
            .map_err(lilt_core::LiltError::from)?;
        let state = match res.code {
            QR_WAITING => Some(QrLoginState::Pending),
            QR_SCANNED => Some(QrLoginState::Scanned),
            QR_CONFIRMED => Some(QrLoginState::Confirmed),
            QR_EXPIRED => Some(QrLoginState::Expired),
            _ => Some(QrLoginState::Refused),
        };
        let profile = if res.code == QR_CONFIRMED {
            let _ = self.client.save_session().await;
            self.client.account().await.ok().flatten()
        } else {
            None
        };
        Ok(QrPollResult {
            state,
            nickname: res.nickname,
            avatar_url: res.avatar_url,
            message: res.message,
            profile,
        })
    }

    async fn logout(&self) -> CoreResult<()> {
        self.client.clear_session().await;
        Ok(())
    }

    async fn current_profile(&self) -> Option<Profile> {
        let s = self.client.session_snapshot();
        if !s.valid() {
            return None;
        }
        Some(Profile {
            user_id: s.music_id.parse().unwrap_or(0),
            nickname: if s.nickname.is_empty() {
                s.music_id
            } else {
                s.nickname
            },
            avatar_url: s.avatar_url,
        })
    }

    async fn user_membership(&self) -> CoreResult<Membership> {
        self.client
            .user_membership()
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn featured_playlists(&self, limit: usize) -> CoreResult<Vec<Playlist>> {
        self.client
            .featured_playlists(limit)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn charts(&self) -> CoreResult<Vec<Playlist>> {
        self.client
            .charts()
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn daily_recommend(&self) -> CoreResult<Vec<Track>> {
        self.client
            .daily_songs()
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn recommended_playlists(&self) -> CoreResult<Vec<Playlist>> {
        self.client
            .recommended_playlists()
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn recommended_song_shelves(&self) -> CoreResult<Vec<SongShelf>> {
        self.client
            .recommended_song_shelves()
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn playlist_square_tabs(&self) -> CoreResult<Vec<SquareTab>> {
        self.client
            .playlist_square_tabs()
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn playlist_all_tags(&self) -> CoreResult<Vec<CategoryGroup>> {
        self.client
            .playlist_all_tags()
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn playlist_square_feed(
        &self,
        from: usize,
        size: usize,
        include_head: bool,
    ) -> CoreResult<SquareFeedPage> {
        self.client
            .playlist_square_feed(from, size, include_head)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn category_basic(&self, category_id: i64) -> CoreResult<CategoryInfo> {
        self.client
            .category_basic(category_id)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn category_playlists(
        &self,
        category_id: i64,
        title_id: i64,
        page: usize,
        last_id: &str,
        size: usize,
        ai: bool,
    ) -> CoreResult<CategoryPlaylistsPage> {
        self.client
            .category_playlists(category_id, title_id, page, last_id, size, ai)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn category_play_tracks(&self, category_id: i64, ai: bool) -> CoreResult<Vec<Track>> {
        self.client
            .category_play_tracks(category_id, ai)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn user_playlists(&self, uid: i64) -> CoreResult<(Vec<Playlist>, Vec<Playlist>)> {
        self.client
            .user_playlists(uid)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn liked_song_ids(&self, uid: i64) -> CoreResult<Vec<i64>> {
        self.client
            .liked_ids(uid)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn like_song(&self, track_id: i64, like: bool) -> CoreResult<()> {
        self.client
            .like(track_id, like)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn liked_albums(&self, limit: usize, offset: usize) -> CoreResult<(Vec<AlbumProfile>, bool)> {
        self.client
            .liked_albums(limit, offset)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn like_album(&self, album_id: i64, like: bool) -> CoreResult<()> {
        self.client
            .like_album_by_id(album_id, like)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn playlist_detail(&self, id: i64) -> CoreResult<Playlist> {
        self.client
            .playlist_detail(id)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn create_playlist(&self, name: &str) -> CoreResult<Playlist> {
        self.client
            .create_playlist(name)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn delete_playlist(&self, id: i64) -> CoreResult<()> {
        self.client
            .delete_playlist(id)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn rename_playlist(&self, id: i64, name: &str) -> CoreResult<()> {
        self.client
            .rename_playlist(id, name)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn add_to_playlist(&self, playlist_id: i64, track_ids: &[i64]) -> CoreResult<()> {
        self.client
            .add_to_playlist(playlist_id, track_ids)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn remove_from_playlist(&self, playlist_id: i64, track_ids: &[i64]) -> CoreResult<()> {
        self.client
            .remove_from_playlist(playlist_id, track_ids)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn subscribe_playlist(&self, playlist_id: i64, subscribe: bool) -> CoreResult<()> {
        if subscribe {
            return Err(lilt_core::LiltError::Unsupported(
                "QQ 音乐暂不支持此功能".into(),
            ));
        }
        self.client
            .unfavorite_playlist(playlist_id)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn artist_detail(&self, id: i64) -> CoreResult<ArtistProfile> {
        self.client
            .artist_detail(id)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn album_detail(&self, id: i64) -> CoreResult<AlbumProfile> {
        self.client
            .album_detail(id)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn user_detail(&self, id: i64) -> CoreResult<User> {
        self.client
            .user_detail(id)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn purchased_songs(&self, limit: usize, offset: usize) -> CoreResult<(Vec<Track>, bool)> {
        self.client
            .purchased_songs(limit, offset)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn purchased_albums(
        &self,
        limit: usize,
        offset: usize,
    ) -> CoreResult<(Vec<AlbumProfile>, bool)> {
        self.client
            .purchased_albums(limit, offset)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn personal_fm(&self, mode: FmMode) -> CoreResult<Vec<Track>> {
        if mode != FmMode::Default {
            return Err(lilt_core::LiltError::Unsupported(
                "QQ 音乐暂不支持此功能".into(),
            ));
        }
        self.client
            .personal_fm(FM_DEFAULT)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn search_page(
        &self,
        query: &str,
        kind: SearchType,
        limit: usize,
        offset: usize,
        source: SearchSource,
    ) -> CoreResult<SearchResult> {
        self.client
            .search_page(query, kind, limit, offset, QqSearchSource::from(source))
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn hot_search(&self) -> CoreResult<Vec<HotSearchItem>> {
        self.client
            .hot_searches()
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn search_suggest(&self, query: &str) -> CoreResult<Suggestions> {
        self.client
            .search_suggest(query)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn thread_comments(
        &self,
        thread_id: &str,
        offset: usize,
        limit: usize,
    ) -> CoreResult<CommentsPage> {
        self.client
            .thread_comments(thread_id, offset, limit)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn track_stream_url(&self, track: &Track, level: &str) -> CoreResult<StreamInfo> {
        if track.id > 0 && !track.mid.is_empty() && self.client.registry.known_track(track.id).is_none() {
            self.client
                .registry
                .remember_tracks(std::slice::from_ref(track));
        }
        self.client
            .song_url(track.id, level)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn track_lyrics(&self, track: &Track) -> CoreResult<LyricPayload> {
        if track.id > 0 && !track.mid.is_empty() && self.client.registry.known_track(track.id).is_none() {
            self.client
                .registry
                .remember_tracks(std::slice::from_ref(track));
        }
        self.client
            .lyrics(track.id)
            .await
            .map_err(lilt_core::LiltError::from)
    }

    async fn track_loudness(&self, track: &Track) -> CoreResult<Option<Loudness>> {
        let vol = self
            .client
            .song_loudness(track)
            .await
            .map_err(lilt_core::LiltError::from)?;
        Ok(Some(vol))
    }

    async fn track_detail(&self, id: i64) -> CoreResult<Track> {
        self.client
            .song_detail(id)
            .await
            .map_err(lilt_core::LiltError::from)
    }
}
