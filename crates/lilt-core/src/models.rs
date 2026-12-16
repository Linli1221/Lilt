use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Deserializes JSON `null` as `T::default()` (used for Go `nil` slices emitted without `omitempty`).
pub(crate) fn deserialize_null_default<'de, D, T>(
    deserializer: D,
) -> std::result::Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    let opt = Option::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artist {
    #[serde(default)]
    pub id: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mid: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Album {
    #[serde(default)]
    pub id: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mid: String,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "picUrl", default)]
    pub pic_url: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Loudness {
    #[serde(default)]
    pub gain: f64,
    #[serde(default)]
    pub peak: f64,
    #[serde(default)]
    pub lra: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Privilege {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub st: i32,
    #[serde(default)]
    pub pl: i32,
}

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Track {
    #[serde(default)]
    pub id: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mid: String,
    #[serde(rename = "mediaMid", default, skip_serializing_if = "String::is_empty")]
    pub media_mid: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub size128: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub size320: i64,
    #[serde(rename = "sizeHiRes", default, skip_serializing_if = "is_zero_i64")]
    pub size_hires: i64,
    #[serde(rename = "sizeFlac", default, skip_serializing_if = "is_zero_i64")]
    pub size_flac: i64,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "ar", default, deserialize_with = "deserialize_null_default")]
    pub artists: Vec<Artist>,
    #[serde(rename = "al", default)]
    pub album: Album,
    /// Duration in milliseconds (`dt` in Go JSON).
    #[serde(rename = "dt", default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub fee: i32,
    #[serde(rename = "alia", default, deserialize_with = "deserialize_null_default")]
    pub alias: Vec<String>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub privilege: Option<Privilege>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<Loudness>,
    #[serde(
        rename = "needsDetails",
        default,
        skip_serializing_if = "is_false"
    )]
    pub needs_details: bool,
}

impl Track {
    pub fn artist_names(&self) -> String {
        match self.artists.len() {
            0 => String::new(),
            1 => self.artists[0].name.clone(),
            _ => self
                .artists
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        }
    }

    pub fn playable(&self) -> bool {
        match self.privilege {
            None => true,
            Some(p) => p.st >= 0 && p.pl > 0,
        }
    }

    pub fn length(&self) -> Duration {
        Duration::from_millis(self.duration_ms.max(0) as u64)
    }

    pub fn detail_url(&self) -> String {
        if !self.mid.is_empty() {
            format!("https://y.qq.com/n/ryqq/songDetail/{}", self.mid)
        } else {
            format!("https://y.qq.com/n/ryqq/songDetail/{}", self.id)
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistCreator {
    #[serde(rename = "userId", default)]
    pub user_id: i64,
    #[serde(default)]
    pub nickname: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackIdEntry {
    #[serde(default)]
    pub id: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartLine {
    #[serde(default)]
    pub first: String,
    #[serde(default)]
    pub second: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Playlist {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "coverImgUrl", default)]
    pub cover_url: String,
    #[serde(rename = "picUrl", default)]
    pub pic_url: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "playCount", default)]
    pub play_count: f64,
    #[serde(rename = "trackCount", default)]
    pub track_count: i32,
    #[serde(rename = "updateFrequency", default)]
    pub update_freq: String,
    #[serde(rename = "specialType", default)]
    pub special_type: i32,
    #[serde(default)]
    pub privacy: i32,
    #[serde(default)]
    pub creator: PlaylistCreator,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub tracks: Vec<Track>,
    #[serde(rename = "trackIds", default, deserialize_with = "deserialize_null_default")]
    pub track_ids: Vec<TrackIdEntry>,
    #[serde(skip)]
    pub preview: Vec<ChartLine>,
}

impl Playlist {
    pub fn cover(&self) -> &str {
        if !self.cover_url.is_empty() {
            &self.cover_url
        } else {
            &self.pic_url
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ArtistProfile {
    #[serde(flatten)]
    pub artist: Artist,
    #[serde(rename = "img1v1Url", default)]
    pub avatar: String,
    #[serde(rename = "picUrl", default)]
    pub pic_url: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub alias: Vec<String>,
    #[serde(default)]
    pub trans: String,
    #[serde(rename = "briefDesc", default)]
    pub brief_desc: String,
    #[serde(rename = "musicSize", default)]
    pub music_size: i32,
    #[serde(rename = "albumSize", default)]
    pub album_size: i32,
    #[serde(default)]
    pub followed: bool,
    #[serde(rename = "accountId", default)]
    pub account_id: i64,
    #[serde(skip)]
    pub songs: Vec<Track>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AlbumProfile {
    #[serde(flatten)]
    pub album: Album,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub artists: Vec<Artist>,
    #[serde(rename = "publishTime", default)]
    pub publish_time: i64,
    #[serde(default)]
    pub size: i32,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub company: String,
    #[serde(skip)]
    pub songs: Vec<Track>,
}

impl AlbumProfile {
    pub fn artist_names(&self) -> String {
        match self.artists.len() {
            0 => String::new(),
            1 => self.artists[0].name.clone(),
            _ => self
                .artists
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(rename = "userId", default)]
    pub user_id: i64,
    #[serde(default)]
    pub nickname: String,
    #[serde(rename = "avatarUrl", default)]
    pub avatar_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    #[serde(rename = "userId", default)]
    pub user_id: i64,
    #[serde(default)]
    pub nickname: String,
    #[serde(rename = "avatarUrl", default)]
    pub avatar_url: String,
    #[serde(default)]
    pub signature: String,
    #[serde(default)]
    pub followeds: i32,
    #[serde(default)]
    pub follows: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StreamInfo {
    #[serde(skip)]
    pub url: String,
    #[serde(default)]
    pub size: i64,
    #[serde(rename = "type", default)]
    pub format: String,
    #[serde(default)]
    pub level: String,
    #[serde(default)]
    pub gain: f64,
    #[serde(default)]
    pub peak: f64,
}

pub const STREAM_LEVELS: &[&str] = &["standard", "higher", "exhigh", "lossless", "hires"];

pub fn is_lossless_level(level: &str) -> bool {
    level == "lossless" || level == "hires"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SearchType {
    #[default]
    Songs = 1,
    Albums = 10,
    Artists = 100,
    Playlists = 1000,
    Users = 1002,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SearchSource {
    #[default]
    Auto,
    New,
    Legacy,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SearchResult {
    pub songs: Vec<Track>,
    pub albums: Vec<AlbumProfile>,
    pub artists: Vec<ArtistProfile>,
    pub playlists: Vec<Playlist>,
    pub users: Vec<User>,
    pub total: usize,
    pub source: SearchSource,
    pub next_offset: usize,
    pub next_page: i32,
}

impl SearchResult {
    pub fn len(&self) -> usize {
        self.songs.len()
            + self.albums.len()
            + self.artists.len()
            + self.playlists.len()
            + self.users.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotSearchItem {
    pub query: String,
    pub title: String,
    pub description: String,
    pub cover_url: String,
    pub direct_id: i64,
    pub score: i64,
    pub kind: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Suggestions {
    pub songs: Vec<Track>,
    pub artists: Vec<Artist>,
    pub albums: Vec<AlbumProfile>,
    pub playlists: Vec<Playlist>,
    pub order: Vec<String>,
}

/// Ordered group of songs from the account's home feed (`SongShelf` in Go; PascalCase JSON).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SongShelf {
    #[serde(rename = "Title", default)]
    pub title: String,
    #[serde(rename = "Tracks", default, deserialize_with = "deserialize_null_default")]
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SquareTab {
    #[serde(rename = "TagID", default)]
    pub id: i64,
    #[serde(rename = "TagName", default)]
    pub name: String,
    #[serde(rename = "TagType", default)]
    pub kind: i32,
    #[serde(rename = "TagFrom", default)]
    pub from: String,
}

impl SquareTab {
    pub fn is_recommend(&self) -> bool {
        self.id == -1 || self.kind == 1
    }

    pub fn is_ai(&self) -> bool {
        self.kind == 5 || self.id == 9527
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryTag {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover: String,
    #[serde(rename = "type", default)]
    pub kind: i32,
    #[serde(default)]
    pub status: i32,
    #[serde(default)]
    pub source: i32,
}

impl CategoryTag {
    pub fn is_ai(&self) -> bool {
        self.source == 1 || self.id == 9527
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryGroup {
    #[serde(rename = "group_id", default)]
    pub id: i64,
    #[serde(rename = "group_name", default)]
    pub name: String,
    #[serde(rename = "v_item", default, deserialize_with = "deserialize_null_default")]
    pub tags: Vec<CategoryTag>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryInfo {
    pub id: i64,
    pub name: String,
    pub children: Vec<CategoryTag>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SquareFeedPage {
    pub head: Vec<Playlist>,
    pub items: Vec<Playlist>,
    pub has_more: bool,
    pub limit: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CategoryPlaylistsPage {
    pub items: Vec<Playlist>,
    pub total: usize,
    pub last_id: String,
    pub has_more: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Membership {
    #[default]
    Unknown,
    Free,
    Green,
    Super,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentUser {
    pub id: i64,
    pub nickname: String,
    pub avatar_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentReply {
    pub nickname: String,
    pub content: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: i64,
    pub remote_id: String,
    pub user: CommentUser,
    pub content: String,
    pub time_ms: i64,
    pub liked_count: i32,
    pub liked: bool,
    pub ip_location: String,
    pub be_replied: Vec<CommentReply>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentsPage {
    pub hot: Vec<Comment>,
    pub latest: Vec<Comment>,
    pub total: i32,
    pub more: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FmMode {
    #[default]
    Default,
    Familiar,
    Explore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RepeatMode {
    #[default]
    Off = 0,
    All = 1,
    One = 2,
}

impl Serialize for RepeatMode {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_u8(*self as u8)
    }
}

impl<'de> Deserialize<'de> for RepeatMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let v = u64::deserialize(deserializer)?;
        Ok(match v % 3 {
            1 => Self::All,
            2 => Self::One,
            _ => Self::Off,
        })
    }
}

/// Persisted playback queue state (`session.json`), compatible with Go `player.Session`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlaybackSession {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub queue: Vec<Track>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub order: Vec<usize>,
    #[serde(default)]
    pub at: isize,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub repeat: RepeatMode,
    /// Playback position in milliseconds.
    #[serde(default)]
    pub position: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub radio: String,
}

pub const SPECTRUM_BANDS: usize = 16;

/// Live playback state broadcast from `AudioEngine` to UI, stage, and shell bridges.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlaybackSnapshot {
    pub current: Option<Track>,
    pub stream: Option<StreamInfo>,
    pub queue: Vec<Track>,
    pub order: Vec<usize>,
    pub at: Option<usize>,
    pub playing: bool,
    pub loading: bool,
    pub seeking: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub download_progress: f32,
    pub volume: f64,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub radio: String,
    pub spectrum: [f32; SPECTRUM_BANDS],
    pub bass_energy: f32,
    pub error: Option<String>,
    pub queue_version: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCommand {
    Play,
    Pause,
    TogglePlay,
    Next,
    Previous,
    SeekMs(u64),
}

// --- Auth / QR Login ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QrLoginKind {
    Qq,
    Wechat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QrLoginState {
    Pending,
    Scanned,
    Confirmed,
    Expired,
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrCodeChallenge {
    pub token: String,
    pub kind: QrLoginKind,
    pub png_bytes: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QrPollResult {
    pub state: Option<QrLoginState>,
    pub nickname: String,
    pub avatar_url: String,
    pub message: String,
    pub profile: Option<Profile>,
}

/// QQ Music credential session matching Go `qqmusic.Session` JSON format.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WechatDevice {
    #[serde(default)]
    pub qimei: String,
    #[serde(default)]
    pub guid: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub brand: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthSession {
    #[serde(rename = "musicid", default)]
    pub music_id: String,
    #[serde(rename = "musickey", default)]
    pub music_key: String,
    #[serde(rename = "loginType", default)]
    pub login_type: i32,
    #[serde(rename = "musickeyCreateTime", default)]
    pub created_at: i64,
    #[serde(rename = "keyExpiresIn", default)]
    pub expires_in: i64,
    #[serde(rename = "nick", default)]
    pub nickname: String,
    #[serde(rename = "logo", default)]
    pub avatar_url: String,
    #[serde(rename = "encryptUin", default)]
    pub encrypt_uin: String,
    #[serde(rename = "openid", default)]
    pub open_id: String,
    #[serde(rename = "access_token", default)]
    pub access_token: String,
    #[serde(rename = "expired_at", default)]
    pub expired_at: i64,
    #[serde(rename = "refresh_token", default)]
    pub refresh_token: String,
    #[serde(rename = "unionid", default)]
    pub union_id: String,
    #[serde(rename = "refresh_key", default)]
    pub refresh_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<WechatDevice>,
}

// --- Lyrics DTOs shared by lilt-lyrics, lilt-stage, and lilt-win-shell ---

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricWord {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

impl LyricWord {
    pub fn progress_at(&self, pos_ms: u64) -> f32 {
        if pos_ms < self.start_ms || self.end_ms <= self.start_ms {
            return 0.0;
        }
        if pos_ms >= self.end_ms {
            return 1.0;
        }
        (pos_ms - self.start_ms) as f32 / (self.end_ms - self.start_ms) as f32
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricLine {
    pub at_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub translation: String,
    pub words: Vec<LyricWord>,
    /// True when words carry explicit QRC/YRC word timestamps.
    pub timed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricPayload {
    #[serde(default)]
    pub lrc: String,
    #[serde(default)]
    pub translation: String,
    #[serde(rename = "timed", default)]
    pub word_timed: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LayoutCacheKey {
    pub font_hash: u64,
    pub font_size_tenths: u32,
    pub dpi: u32,
    pub max_width_px: u32,
    pub text_hash: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskbarCoverGeometry {
    pub size_px: u32,
    pub corner_radius_px: u32,
    pub gap_px: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopLyricsPalette {
    /// ARGB packed color (`0xAARRGGBB`) for the sung highlight.
    pub highlight_argb: u32,
    /// ARGB packed color for the unsung primary text.
    pub base_argb: u32,
    /// ARGB packed color for translation / secondary text.
    pub secondary_argb: u32,
    /// ARGB packed color for shadow/outline for contrast.
    pub shadow_argb: u32,
}

/// Pure-data snapshot consumed by `lilt-stage` and `lilt-win-shell`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LyricFrameSnapshot {
    pub track_id: i64,
    pub track_title: String,
    pub artist_names: String,
    pub playing: bool,
    pub instrumental: bool,
    pub lyrics_loaded: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub active_line_index: Option<usize>,
    pub current_line: Option<LyricLine>,
    pub next_line: Option<LyricLine>,
    /// Normalized 0.0..=1.0 progress across each word in `current_line`.
    pub current_word_progress: Vec<f32>,
    /// Alternated display lines (primary, secondary) for dual-line desktop/taskbar views.
    pub primary_text: String,
    pub secondary_text: String,
    pub primary_progress: f32,
    pub taskbar_cover: TaskbarCoverGeometry,
    pub desktop_palette: DesktopLyricsPalette,
    pub revision: u64,
}

// --- Updater DTOs ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRelease {
    pub version: String,
    pub notes: String,
    pub published_at: Option<DateTime<Utc>>,
    pub asset_name: String,
    pub download_url: String,
    pub sha256_hex: String,
    pub signature_base64: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Available,
    Downloading,
    Installing,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct UpdateProgress {
    pub downloaded: u64,
    pub total: u64,
    pub fraction: f32,
}

// --- WinShell / Diagnostics DTOs ---

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryStats {
    pub working_set_bytes: u64,
    pub private_bytes: u64,
    pub peak_working_set_bytes: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcessCpuStats {
    pub total_cpu_ms: u64,
    pub cpu_percent: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowMainWindow,
    TogglePlay,
    Next,
    Previous,
    ToggleLyrics,
    SwitchLyricsMode,
    CheckUpdates,
    Quit,
}
