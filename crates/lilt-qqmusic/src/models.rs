use chrono::Utc;
use lilt_core::{Album, Artist, Loudness, Track};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const USER_AGENT: &str = "QQMusic 14090008(android 10)";
pub const DEFAULT_MUSICU_URL: &str = "https://u.y.qq.com/cgi-bin/musicu.fcg";
pub const DEFAULT_CGI_BASE: &str = "https://c.y.qq.com";

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WechatDevice {
    #[serde(rename = "androidId", default)]
    pub android_id: String,
    #[serde(rename = "openUdid", default)]
    pub open_udid: String,
    #[serde(default)]
    pub imei: String,
    #[serde(default)]
    pub qimei: String,
    #[serde(default)]
    pub qimei36: String,
    #[serde(default)]
    pub uid: String,
    #[serde(default)]
    pub sid: String,
}

impl WechatDevice {
    pub fn comm(&self) -> Map<String, Value> {
        let mut comm = Map::new();
        comm.insert("ct".into(), Value::from(11));
        comm.insert("cv".into(), Value::from(14090008));
        comm.insert("v".into(), Value::from(14090008));
        comm.insert("chid".into(), Value::from("10003505"));
        comm.insert("tmeAppID".into(), Value::from("qqmusic"));
        comm.insert("QIMEI".into(), Value::from(self.qimei.as_str()));
        comm.insert("QIMEI36".into(), Value::from(self.qimei36.as_str()));
        comm.insert("OpenUDID".into(), Value::from(self.open_udid.as_str()));
        comm.insert("udid".into(), Value::from(self.open_udid.as_str()));
        comm.insert("OpenUDID2".into(), Value::from(self.open_udid.as_str()));
        comm.insert("aid".into(), Value::from(self.android_id.as_str()));
        comm.insert("os_ver".into(), Value::from("10"));
        comm.insert("phonetype".into(), Value::from("MI 6"));
        comm.insert("devicelevel".into(), Value::from("29"));
        comm.insert("newdevicelevel".into(), Value::from("29"));
        comm.insert(
            "rom".into(),
            Value::from("xiaomi/iarim/sagit:10/eomam.200122.001/2001221:user/release-keys"),
        );
        if !self.uid.is_empty() {
            comm.insert("uid".into(), Value::from(self.uid.as_str()));
            comm.insert("sid".into(), Value::from(self.sid.as_str()));
        }
        comm
    }
}

/// QQ Music credential session matching Go `qqmusic.Session` JSON format bit-for-bit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    #[serde(rename = "musicid", default)]
    pub music_id: String,
    #[serde(rename = "musickey", default)]
    pub music_key: String,
    #[serde(rename = "loginType", default)]
    pub login_type: i32,
    #[serde(
        rename = "musickeyCreateTime",
        default,
        skip_serializing_if = "is_zero_i64"
    )]
    pub created_at: i64,
    #[serde(rename = "keyExpiresIn", default, skip_serializing_if = "is_zero_i64")]
    pub expires_in: i64,
    #[serde(rename = "nick", default, skip_serializing_if = "String::is_empty")]
    pub nickname: String,
    #[serde(rename = "logo", default, skip_serializing_if = "String::is_empty")]
    pub avatar_url: String,
    #[serde(rename = "encryptUin", default, skip_serializing_if = "String::is_empty")]
    pub encrypt_uin: String,
    #[serde(rename = "openid", default, skip_serializing_if = "String::is_empty")]
    pub open_id: String,
    #[serde(
        rename = "access_token",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub access_token: String,
    #[serde(rename = "expired_at", default, skip_serializing_if = "is_zero_i64")]
    pub expired_at: i64,
    #[serde(
        rename = "refresh_token",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub refresh_token: String,
    #[serde(rename = "unionid", default, skip_serializing_if = "String::is_empty")]
    pub union_id: String,
    #[serde(
        rename = "refresh_key",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub refresh_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<WechatDevice>,
}

impl Session {
    pub fn valid(&self) -> bool {
        self.valid_at(Utc::now().timestamp())
    }

    pub fn valid_at(&self, now_unix: i64) -> bool {
        if self.music_key.is_empty()
            || self.music_id.is_empty()
            || (self.login_type != 1 && self.login_type != 2)
        {
            return false;
        }
        let Ok(id) = self.music_id.parse::<i64>() else {
            return false;
        };
        id > 0 && (self.created_at <= 0 || self.expires_in <= 0 || now_unix < self.created_at + self.expires_in)
    }

    pub fn can_refresh(&self) -> bool {
        if (self.login_type != 1 && self.login_type != 2) || self.music_key.is_empty() {
            return false;
        }
        let Ok(id) = self.music_id.parse::<i64>() else {
            return false;
        };
        id > 0 && (!self.refresh_key.is_empty() || !self.refresh_token.is_empty())
    }

    pub fn authenticated_comm(&self) -> Map<String, Value> {
        let mut comm = if let Some(dev) = &self.device {
            dev.comm()
        } else {
            let mut m = Map::new();
            m.insert("ct".into(), Value::from(11));
            m.insert("cv".into(), Value::from(14090008));
            m.insert("v".into(), Value::from(14090008));
            m.insert("chid".into(), Value::from("10003505"));
            m.insert("tmeAppID".into(), Value::from("qqmusic"));
            m
        };
        comm.insert("qq".into(), Value::from(self.music_id.as_str()));
        comm.insert("authst".into(), Value::from(self.music_key.as_str()));
        comm.insert("tmeLoginType".into(), Value::from(self.login_type));
        comm
    }

    pub fn cookie_header(&self) -> String {
        format!(
            "uin={}; qqmusic_uin={}; qm_keyst={}; qqmusic_key={}",
            self.music_id, self.music_id, self.music_key, self.music_key
        )
    }
}

pub fn obj(val: Option<&Value>) -> Option<&Map<String, Value>> {
    val.and_then(|v| v.as_object())
}

pub fn text(o: &Map<String, Value>, keys: &[&str]) -> String {
    for &k in keys {
        if let Some(Value::String(s)) = o.get(k) {
            if !s.is_empty() {
                return s.clone();
            }
        }
    }
    String::new()
}

pub fn parse_number(val: Option<&Value>) -> Option<i64> {
    let val = val?;
    match val {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok())),
        Value::String(s) => s.parse::<i64>().ok(),
        _ => None,
    }
}

pub fn number(o: &Map<String, Value>, keys: &[&str]) -> i64 {
    for &k in keys {
        if let Some(n) = parse_number(o.get(k)) {
            return n;
        }
    }
    0
}

pub fn objects<'a>(o: &'a Map<String, Value>, keys: &[&str]) -> Vec<&'a Map<String, Value>> {
    for &k in keys {
        if let Some(Value::Array(arr)) = o.get(k) {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                if let Some(m) = item.as_object() {
                    out.push(m);
                }
            }
            return out;
        }
    }
    Vec::new()
}

pub fn album_cover(mid: &str) -> String {
    if mid.is_empty() {
        String::new()
    } else {
        format!("https://y.gtimg.cn/music/photo_new/T002R500x500M000{mid}.jpg?max_age=2592000")
    }
}

pub fn artist_cover(mid: &str) -> String {
    if mid.is_empty() {
        String::new()
    } else {
        format!("https://y.gtimg.cn/music/photo_new/T001R500x500M000{mid}.jpg?max_age=2592000")
    }
}

const IMAGE_SIZE_BUCKETS: &[(usize, &str)] = &[
    (90, "R90x90M000"),
    (120, "R120x120M000"),
    (150, "R150x150M000"),
    (180, "R180x180M000"),
    (300, "R300x300M000"),
    (500, "R500x500M000"),
    (800, "R800x800M000"),
];

pub fn sized(pic: &str, n: usize) -> String {
    if pic.is_empty() {
        return String::new();
    }
    let want = IMAGE_SIZE_BUCKETS
        .iter()
        .find(|&&(max, _)| n <= max)
        .map(|&(_, suffix)| suffix)
        .unwrap_or("R800x800M000");

    let s = if pic.contains("http://") {
        pic.replacen("http://", "https://", 1)
    } else {
        pic.to_string()
    };

    let bytes = s.as_bytes();
    let mut out = String::new();
    let mut scan = 0usize;
    let mut copied = 0usize;

    while let Some(rel) = s[scan..].find("T00") {
        let i = scan + rel;
        if i + 5 >= bytes.len()
            || (bytes[i + 3] != b'1' && bytes[i + 3] != b'2')
            || bytes[i + 4] != b'R'
        {
            scan = i + 3;
            continue;
        }
        let mut j = i + 5;
        let d1 = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j == d1 || j >= bytes.len() || bytes[j] != b'x' {
            scan = i + 4;
            continue;
        }
        j += 1;
        let d2 = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j == d2 || j + 4 > bytes.len() || &bytes[j..j + 4] != b"M000" {
            scan = i + 4;
            continue;
        }
        let end = j + 4;
        if &s[i + 4..end] == want {
            scan = end;
            continue;
        }
        if out.is_empty() {
            out.reserve(s.len() + 8);
        }
        out.push_str(&s[copied..i + 4]);
        out.push_str(want);
        scan = end;
        copied = end;
    }

    if out.is_empty() {
        s
    } else {
        out.push_str(&s[copied..]);
        out
    }
}

pub fn normalize_playlist_cover(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return s;
    }
    if let Some(rest) = s.strip_prefix("http://") {
        s = format!("https://{rest}");
    }
    if let Some(idx) = s.find("/300?") {
        return format!("{}/600?{}", &s[..idx], &s[idx + "/300?".len()..]);
    }
    if let Some(prefix) = s.strip_suffix("/300") {
        return format!("{prefix}/600");
    }
    s
}

pub fn parse_artist(o: &Map<String, Value>) -> Artist {
    Artist {
        id: number(o, &["id", "singerid", "singer_id", "singerID"]),
        mid: text(
            o,
            &["mid", "singermid", "singer_mid", "singerMid", "singerMID"],
        ),
        name: text(o, &["name", "singername", "singer_name", "singerName"]),
    }
}

pub fn parse_album(o: &Map<String, Value>) -> Album {
    let mid = text(
        o,
        &["mid", "albummid", "albumMID", "albumMid", "album_mid"],
    );
    Album {
        id: number(o, &["id", "albumid", "albumID", "album_id"]),
        pic_url: album_cover(&mid),
        mid,
        name: text(
            o,
            &["name", "title", "albumname", "albumName", "album_name"],
        ),
    }
}

pub fn parse_track(mut o: &Map<String, Value>) -> Track {
    if let Some(nested) = obj(o.get("musicData")) {
        o = nested;
    }
    if let Some(nested) = obj(o.get("songInfo")) {
        o = nested;
    }
    if let Some(nested) = obj(o.get("track_info")) {
        o = nested;
    }

    let mut t = Track {
        id: number(o, &["id", "songid", "songId"]),
        mid: text(o, &["mid", "songmid", "songMid"]),
        name: text(o, &["title", "name", "songname", "songName"]),
        duration_ms: number(o, &["interval"]) * 1000,
        ..Default::default()
    };

    if let Some(raw_vol) = o.get("volume") {
        if !raw_vol.is_null() {
            if let Ok(vol) = serde_json::from_value::<Loudness>(raw_vol.clone()) {
                if vol.peak >= 0.0 {
                    t.volume = Some(vol);
                }
            }
        }
    }

    for a in objects(o, &["singer", "singers"]) {
        t.artists.push(parse_artist(a));
    }

    if let Some(al) = obj(o.get("album")) {
        t.album = parse_album(al);
    }
    if t.album.id == 0 {
        let mid = text(o, &["albummid", "album_mid"]);
        t.album = Album {
            id: number(o, &["albumid", "album_id"]),
            pic_url: album_cover(&mid),
            mid,
            name: text(o, &["albumname", "album_name"]),
        };
    }

    if let Some(file) = obj(o.get("file")) {
        t.media_mid = text(file, &["media_mid"]);
        t.size128 = number(file, &["size_128mp3"]);
        t.size320 = number(file, &["size_320mp3"]);
        t.size_flac = number(file, &["size_flac"]);
        t.size_hires = number(file, &["size_hires"]);
    }
    if t.size128 == 0 {
        t.size128 = number(o, &["size128"]);
    }
    if t.size320 == 0 {
        t.size320 = number(o, &["size320"]);
    }
    if t.size_flac == 0 {
        t.size_flac = number(o, &["sizeflac"]);
    }
    if t.media_mid.is_empty() {
        t.media_mid = text(o, &["strMediaMid", "media_mid"]);
    }
    t
}

pub fn album_company(data: &Map<String, Value>) -> String {
    let primary = text(data, &["company"]);
    let alt = obj(data.get("company_new"))
        .map(|m| text(m, &["name"]))
        .unwrap_or_default();
    for raw in [primary, alt] {
        let cleaned = raw.replace("\r\n", "\n").trim().to_string();
        match cleaned.as_str() {
            "" | "未确定" | "未確定" => continue,
            _ => return cleaned,
        }
    }
    String::new()
}

pub fn parse_date_ms(s: &str) -> i64 {
    if let Ok(d) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        if let Some(dt) = d.and_hms_opt(0, 0, 0) {
            return dt.and_utc().timestamp_millis();
        }
    }
    0
}
