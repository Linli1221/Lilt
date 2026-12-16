use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use lilt_core::atomic::write_atomic;
use lilt_core::{AppPaths, Loudness, Track};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::task::JoinHandle;

use crate::error::{ProtocolError, QqError};
use crate::models::{number, parse_track, text};
use crate::registry::MediaRegistry;

pub const LOUDNESS_LIFETIME_SECS: i64 = 30 * 24 * 60 * 60;
pub const LOUDNESS_SAVE_DELAY: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LoudnessEntry {
    volume: Loudness,
    at: DateTime<Utc>,
}

type CachePathFn = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

struct CacheInner {
    loaded: bool,
    path: Option<PathBuf>,
    entries: HashMap<String, LoudnessEntry>,
    last_put: Option<DateTime<Utc>>,
    save_task: Option<JoinHandle<()>>,
    version: u64,
    written_version: u64,
}

pub struct LoudnessCache {
    inner: Mutex<CacheInner>,
    write_mu: tokio::sync::Mutex<()>,
    path_fn: CachePathFn,
}

impl Default for LoudnessCache {
    fn default() -> Self {
        Self::new(Arc::new(|| {
            AppPaths::resolve()
                .ok()
                .map(|p| p.user_data_dir.join("qqmusic-loudness.json"))
        }))
    }
}

impl LoudnessCache {
    pub fn new(path_fn: CachePathFn) -> Self {
        Self {
            inner: Mutex::new(CacheInner {
                loaded: false,
                path: None,
                entries: HashMap::new(),
                last_put: None,
                save_task: None,
                version: 0,
                written_version: 0,
            }),
            write_mu: tokio::sync::Mutex::new(()),
            path_fn,
        }
    }

    fn ensure_loaded(&self, inner: &mut CacheInner) {
        if inner.loaded {
            return;
        }
        inner.loaded = true;
        inner.entries.clear();
        let Some(path) = (self.path_fn)() else {
            return;
        };
        inner.path = Some(path.clone());
        if let Ok(bytes) = fs::read(&path) {
            if let Ok(entries) = serde_json::from_slice::<HashMap<String, LoudnessEntry>>(&bytes) {
                inner.entries = entries;
            }
        }
    }

    pub fn get(&self, mid: &str, now: DateTime<Utc>) -> Option<Loudness> {
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        let entry = inner.entries.get(mid)?;
        if now - entry.at >= ChronoDuration::seconds(LOUDNESS_LIFETIME_SECS)
            || entry.volume.peak < 0.0
        {
            return None;
        }
        Some(entry.volume)
    }

    pub fn put(self: &Arc<Self>, volumes: &HashMap<String, Loudness>, now: DateTime<Utc>) {
        if volumes.is_empty() {
            return;
        }
        let mut inner = self.inner.lock();
        self.ensure_loaded(&mut inner);
        for (mid, &volume) in volumes {
            if !mid.is_empty() {
                inner
                    .entries
                    .insert(mid.clone(), LoudnessEntry { volume, at: now });
            }
        }
        if inner.last_put.is_none_or(|prev| now > prev) {
            inner.last_put = Some(now);
        }
        inner.version += 1;
        if inner.save_task.is_none() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let this = Arc::clone(self);
                inner.save_task = Some(handle.spawn(async move {
                    tokio::time::sleep(LOUDNESS_SAVE_DELAY).await;
                    this.persist(true).await;
                }));
            }
        }
    }

    pub async fn flush(&self) {
        self.persist(false).await;
    }

    async fn persist(&self, scheduled: bool) {
        let _write_guard = self.write_mu.lock().await;
        let (path, snapshot, ver) = {
            let mut inner = self.inner.lock();
            if scheduled {
                inner.save_task = None;
            } else if let Some(handle) = inner.save_task.take() {
                handle.abort();
            }
            let ver = inner.version;
            if ver == inner.written_version {
                return;
            }
            if let Some(last_put) = inner.last_put {
                inner.entries.retain(|_, entry| {
                    last_put - entry.at < ChronoDuration::seconds(LOUDNESS_LIFETIME_SECS)
                        && entry.volume.peak >= 0.0
                });
            }
            let Some(path) = inner.path.clone() else {
                return;
            };
            (path, inner.entries.clone(), ver)
        };

        let Ok(bytes) = serde_json::to_vec(&snapshot) else {
            return;
        };
        if write_atomic(&path, &bytes).is_ok() {
            self.inner.lock().written_version = ver;
        }
    }
}

pub fn decode_loudness_batch(
    tracks: &[Track],
    body: &[u8],
    registry: &MediaRegistry,
) -> Result<HashMap<String, Loudness>, QqError> {
    const MODULE: &str = "music.pf_song_detail_svr";

    let response: Map<String, Value> = serde_json::from_slice(body)
        .map_err(|e| QqError::Message(format!("qqmusic: malformed loudness response: {e}")))?;

    let code = response
        .get("code")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| QqError::Message("qqmusic: missing loudness gateway status".into()))?;
    if code != 0 {
        let first_method = if tracks.first().is_some_and(|t| t.mid.is_empty()) {
            "get_song_detail"
        } else {
            "get_song_detail_yqq"
        };
        return Err(QqError::Protocol(ProtocolError {
            global_code: code,
            code: 0,
            module: MODULE.into(),
            method: first_method.into(),
        }));
    }

    let mut volumes = HashMap::with_capacity(tracks.len());
    let mut failures: Vec<QqError> = Vec::new();
    let mut to_remember = Vec::new();

    for (i, track) in tracks.iter().enumerate() {
        let method = if track.mid.is_empty() {
            "get_song_detail"
        } else {
            "get_song_detail_yqq"
        };
        let key = format!("req_{i}");
        let Some(reply_val) = response.get(&key) else {
            failures.push(QqError::Message(
                "qqmusic: missing loudness RPC status".into(),
            ));
            continue;
        };
        let Some(reply_obj) = reply_val.as_object() else {
            failures.push(QqError::Message(
                "qqmusic: missing loudness RPC status".into(),
            ));
            continue;
        };
        let Some(reply_code) = reply_obj.get("code").and_then(|v| v.as_i64()) else {
            failures.push(QqError::Message(
                "qqmusic: missing loudness RPC status".into(),
            ));
            continue;
        };
        let subcode = reply_obj
            .get("subcode")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        if reply_code != 0 || subcode != 0 {
            let status = if reply_code != 0 {
                reply_code
            } else {
                subcode
            };
            failures.push(QqError::Protocol(ProtocolError {
                global_code: code,
                code: status,
                module: MODULE.into(),
                method: method.into(),
            }));
            continue;
        }
        let Some(track_info) = reply_obj
            .get("data")
            .and_then(|d| d.get("track_info"))
            .and_then(|t| t.as_object())
        else {
            failures.push(QqError::Message("qqmusic: missing loudness track".into()));
            continue;
        };

        let mid = text(track_info, &["mid", "songmid", "songMid"]);
        let id = number(track_info, &["id", "songid", "songId"]);
        if mid.is_empty()
            || (!track.mid.is_empty() && mid != track.mid)
            || (track.mid.is_empty() && id != track.id)
        {
            failures.push(QqError::Message(
                "qqmusic: loudness song identity mismatch".into(),
            ));
            continue;
        }

        let detail = parse_track(track_info);
        if let Some(raw_vol) = track_info.get("volume") {
            if !raw_vol.is_null() && detail.volume.is_none() {
                failures.push(QqError::Message(
                    "qqmusic: malformed loudness measurement".into(),
                ));
                continue;
            }
        }

        let volume = detail.volume.unwrap_or_default();
        volumes.insert(detail.mid.clone(), volume);
        to_remember.push(detail);
    }

    if !to_remember.is_empty() {
        registry.remember_tracks(&to_remember);
    }

    if failures.is_empty() {
        Ok(volumes)
    } else {
        // Return partial measurements alongside the first error via dedicated helper when needed.
        Err(failures.remove(0))
    }
}

/// Variant returning partial successes even when some tracks in a batch fail.
pub fn decode_loudness_batch_partial(
    tracks: &[Track],
    body: &[u8],
    registry: &MediaRegistry,
) -> (HashMap<String, Loudness>, Option<QqError>) {
    const MODULE: &str = "music.pf_song_detail_svr";

    let response: Map<String, Value> = match serde_json::from_slice(body) {
        Ok(m) => m,
        Err(e) => {
            return (
                HashMap::new(),
                Some(QqError::Message(format!(
                    "qqmusic: malformed loudness response: {e}"
                ))),
            );
        }
    };

    let Some(code) = response.get("code").and_then(|v| v.as_i64()) else {
        return (
            HashMap::new(),
            Some(QqError::Message(
                "qqmusic: missing loudness gateway status".into(),
            )),
        );
    };
    if code != 0 {
        let first_method = if tracks.first().is_some_and(|t| t.mid.is_empty()) {
            "get_song_detail"
        } else {
            "get_song_detail_yqq"
        };
        return (
            HashMap::new(),
            Some(QqError::Protocol(ProtocolError {
                global_code: code,
                code: 0,
                module: MODULE.into(),
                method: first_method.into(),
            })),
        );
    }

    let mut volumes = HashMap::with_capacity(tracks.len());
    let mut first_err: Option<QqError> = None;
    let mut to_remember = Vec::new();
    let mut push_err = |err: QqError| {
        if first_err.is_none() {
            first_err = Some(err);
        }
    };

    for (i, track) in tracks.iter().enumerate() {
        let method = if track.mid.is_empty() {
            "get_song_detail"
        } else {
            "get_song_detail_yqq"
        };
        let key = format!("req_{i}");
        let Some(reply_obj) = response.get(&key).and_then(|v| v.as_object()) else {
            push_err(QqError::Message(
                "qqmusic: missing loudness RPC status".into(),
            ));
            continue;
        };
        let Some(reply_code) = reply_obj.get("code").and_then(|v| v.as_i64()) else {
            push_err(QqError::Message(
                "qqmusic: missing loudness RPC status".into(),
            ));
            continue;
        };
        let subcode = reply_obj
            .get("subcode")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        if reply_code != 0 || subcode != 0 {
            let status = if reply_code != 0 {
                reply_code
            } else {
                subcode
            };
            push_err(QqError::Protocol(ProtocolError {
                global_code: code,
                code: status,
                module: MODULE.into(),
                method: method.into(),
            }));
            continue;
        }
        let Some(track_info) = reply_obj
            .get("data")
            .and_then(|d| d.get("track_info"))
            .and_then(|t| t.as_object())
        else {
            push_err(QqError::Message("qqmusic: missing loudness track".into()));
            continue;
        };
        let mid = text(track_info, &["mid", "songmid", "songMid"]);
        let id = number(track_info, &["id", "songid", "songId"]);
        if mid.is_empty()
            || (!track.mid.is_empty() && mid != track.mid)
            || (track.mid.is_empty() && id != track.id)
        {
            push_err(QqError::Message(
                "qqmusic: loudness song identity mismatch".into(),
            ));
            continue;
        }
        let detail = parse_track(track_info);
        if let Some(raw_vol) = track_info.get("volume") {
            if !raw_vol.is_null() && detail.volume.is_none() {
                push_err(QqError::Message(
                    "qqmusic: malformed loudness measurement".into(),
                ));
                continue;
            }
        }
        let volume = detail.volume.unwrap_or_default();
        volumes.insert(detail.mid.clone(), volume);
        to_remember.push(detail);
    }

    if !to_remember.is_empty() {
        registry.remember_tracks(&to_remember);
    }
    (volumes, first_err)
}

pub fn deduplicate_loudness_tracks(
    tracks: &[Track],
    registry: &MediaRegistry,
    cache: &LoudnessCache,
    now: DateTime<Utc>,
) -> (HashMap<String, Loudness>, Vec<Track>) {
    let mut volumes = HashMap::with_capacity(tracks.len());
    let mut missing = Vec::with_capacity(tracks.len());
    let mut seen = HashSet::with_capacity(tracks.len());

    for raw_track in tracks {
        let mut track = raw_track.clone();
        if track.mid.is_empty() {
            if let Some(known) = registry.known_track(track.id) {
                track = known;
            }
        }
        let key = if !track.mid.is_empty() {
            track.mid.clone()
        } else {
            format!("id:{}", track.id)
        };
        if !seen.insert(key) {
            continue;
        }
        if !track.mid.is_empty() {
            if let Some(vol) = cache.get(&track.mid, now) {
                volumes.insert(track.mid.clone(), vol);
                continue;
            }
        }
        missing.push(track);
    }
    (volumes, missing)
}
