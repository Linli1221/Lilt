use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use lilt_core::atomic::{long_path, write_atomic};
use lilt_core::cache::{
    CachedHomeCatalog, CachedHomeFeed, CachedLikedIds, CachedLyrics, CachedPlaylist,
    CachedPurchasedAlbums, CachedPurchasedSongs, CachedUserPlaylists,
};
use lilt_core::{AlbumProfile, Playlist, StreamInfo, Track, STREAM_LEVELS};
use parking_lot::{Condvar, Mutex};
use reqwest::Client;
use serde::de::DeserializeOwned;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::download::{temporary_download_file, Download};

pub const COVERS_SUBDIR: &str = "covers";
pub const LYRICS_SUBDIR: &str = "lyrics";
pub const PLAYLISTS_SUBDIR: &str = "playlists";
pub const PURCHASED_SUBDIR: &str = "purchased";
pub const HOME_SUBDIR: &str = "home";

pub const COVER_EXT: &str = ".img";
pub const LYRIC_EXT: &str = ".json";
pub const PLAYLIST_EXT: &str = ".json";
pub const PURCHASED_EXT: &str = ".json";
pub const HOME_EXT: &str = ".json";

const LRU_TOUCH_INTERVAL: Duration = Duration::from_secs(600);
const PART_SWEEP_INTERVAL: Duration = Duration::from_secs(600);
const PRUNE_INTERVAL: Duration = Duration::from_secs(60);
const MIN_PRUNE_BATCH: u64 = 1 << 20;
const MAX_PRUNE_BATCH: u64 = 16 << 20;

static PART_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub(crate) struct CachedItem {
    pub path: PathBuf,
    pub size: u64,
    pub used: SystemTime,
    pub is_song: bool,
}

struct PruneState {
    limit: u64,
    pending_bytes: u64,
    last_prune: Option<SystemTime>,
    last_drop_part: Option<SystemTime>,
    prune_active: bool,
    prune_again: bool,
    prune_keep: Option<PathBuf>,
}

/// Shared LRU disk cache for songs, covers, lyrics, playlists, purchased lists, and home feeds,
/// backward-compatible with Go `internal/player/cache.go`.
pub struct Cache {
    dir: PathBuf,
    mu: Mutex<PruneState>,
    prune_cv: Condvar,
    scan_mu: Mutex<()>,
    prune_mu: Mutex<()>,
    published: Mutex<Option<HashSet<PathBuf>>>,
}

impl Cache {
    pub fn new(dir: impl Into<PathBuf>, limit_bytes: u64) -> Arc<Self> {
        Arc::new(Self {
            dir: dir.into(),
            mu: Mutex::new(PruneState {
                limit: limit_bytes,
                pending_bytes: 0,
                last_prune: None,
                last_drop_part: None,
                prune_active: false,
                prune_again: false,
                prune_keep: None,
            }),
            prune_cv: Condvar::new(),
            scan_mu: Mutex::new(()),
            prune_mu: Mutex::new(()),
            published: Mutex::new(None),
        })
    }

    pub fn directory(&self) -> &Path {
        &self.dir
    }

    pub fn current_limit(&self) -> u64 {
        self.mu.lock().limit
    }

    pub fn set_limit(self: &Arc<Self>, limit_bytes: u64) {
        self.mu.lock().limit = limit_bytes;
        self.prune(None);
    }

    pub fn cache_key(id: i64, level: &str) -> String {
        format!("{id}-{level}")
    }

    pub fn cover_cache_key(url: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(url.as_bytes());
        hex::encode(hasher.finalize())
    }

    pub fn cover_path(&self, url: &str) -> PathBuf {
        self.dir
            .join(COVERS_SUBDIR)
            .join(format!("{}{COVER_EXT}", Self::cover_cache_key(url)))
    }

    pub fn lyric_path(&self, id: i64) -> PathBuf {
        self.dir.join(LYRICS_SUBDIR).join(format!("{id}{LYRIC_EXT}"))
    }

    pub fn playlist_path(&self, id: i64) -> PathBuf {
        self.dir
            .join(PLAYLISTS_SUBDIR)
            .join(format!("{id}{PLAYLIST_EXT}"))
    }

    pub fn user_playlists_path(&self, uid: i64) -> PathBuf {
        self.dir
            .join(PLAYLISTS_SUBDIR)
            .join(format!("user-{uid}{PLAYLIST_EXT}"))
    }

    pub fn liked_ids_path(&self, uid: i64) -> PathBuf {
        self.dir
            .join(PLAYLISTS_SUBDIR)
            .join(format!("liked-{uid}{PLAYLIST_EXT}"))
    }

    pub fn purchased_songs_path(&self, uid: i64) -> PathBuf {
        self.dir
            .join(PURCHASED_SUBDIR)
            .join(format!("songs-{uid}{PURCHASED_EXT}"))
    }

    pub fn purchased_albums_path(&self, uid: i64) -> PathBuf {
        self.dir
            .join(PURCHASED_SUBDIR)
            .join(format!("albums-{uid}{PURCHASED_EXT}"))
    }

    pub fn home_catalog_path(&self) -> PathBuf {
        self.dir.join(HOME_SUBDIR).join(format!("catalog{HOME_EXT}"))
    }

    pub fn home_feed_path(&self, uid: i64) -> PathBuf {
        let name = if uid > 0 {
            format!("user-{uid}")
        } else {
            "guest".to_string()
        };
        self.dir.join(HOME_SUBDIR).join(format!("{name}{HOME_EXT}"))
    }

    pub fn keepable(level: &str, ext: &str) -> bool {
        STREAM_LEVELS.contains(&level) && (ext == "mp3" || ext == "flac")
    }

    /// Looks up a cached song at `level` or higher quality (`STREAM_LEVELS[at..]`).
    pub fn lookup(&self, id: i64, level: &str) -> Option<(Arc<Download>, StreamInfo)> {
        let at = STREAM_LEVELS
            .iter()
            .position(|&l| l == level)
            .unwrap_or(0);
        for &lv in &STREAM_LEVELS[at..] {
            let key = Self::cache_key(id, lv);
            let meta_path = self.dir.join(format!("{key}.json"));
            let Ok(meta_bytes) = fs::read(long_path(&meta_path)) else {
                continue;
            };
            let Ok(st) = serde_json::from_slice::<StreamInfo>(&meta_bytes) else {
                continue;
            };
            if !Self::keepable(lv, &st.format) {
                continue;
            }
            let audio_path = self.dir.join(format!("{key}.{}", st.format));
            let Ok(file) = File::open(long_path(&audio_path)) else {
                continue;
            };
            let Ok(meta) = file.metadata() else {
                continue;
            };
            let file_len = meta.len();
            if st.size <= 0 || file_len != st.size as u64 {
                continue;
            }
            if let Ok(mtime) = meta.modified() {
                touch_lru(&audio_path, mtime);
            }
            return Some((Download::from_open_file(file, audio_path, file_len), st));
        }
        None
    }

    /// Creates a `.part` file for streaming into cache, or `None` if cache won't keep it.
    pub fn part(&self, st: &StreamInfo) -> Option<(File, PathBuf)> {
        let limit = self.current_limit();
        if limit == 0 || (st.size > 0 && st.size as u64 > limit / 4) {
            return None;
        }
        if fs::create_dir_all(long_path(&self.dir)).is_err() {
            return None;
        }
        for _ in 0..16 {
            let seq = PART_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = self.dir.join(format!("{}-{seq}.part", std::process::id()));
            if let Ok(file) = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(long_path(&path))
            {
                return Some((file, path));
            }
        }
        None
    }

    /// Finalizes a downloaded `.part` file into `<id>-<level>.<ext>` + `<id>-<level>.json`
    /// under `prune_mu`, closing and reopening cleanly for Windows rename semantics.
    pub fn keep_open(
        self: &Arc<Self>,
        id: i64,
        st: &StreamInfo,
        file: File,
        part_path: PathBuf,
        n: u64,
    ) -> io::Result<(Option<File>, Option<PathBuf>, bool)> {
        let _prune_guard = self.prune_mu.lock();
        drop(file);
        let (final_path, kept) = self.keep_locked(id, st, &part_path, n);
        let reopened = File::open(long_path(&final_path))?;
        Ok((Some(reopened), Some(final_path), kept))
    }

    /// Finalizes an already-closed `.part` file into the persistent cache.
    pub fn keep(&self, id: i64, st: &StreamInfo, part_path: &Path, n: u64) -> (PathBuf, bool) {
        let _prune_guard = self.prune_mu.lock();
        self.keep_locked(id, st, part_path, n)
    }

    fn keep_locked(
        &self,
        id: i64,
        st: &StreamInfo,
        part_path: &Path,
        n: u64,
    ) -> (PathBuf, bool) {
        let limit = self.current_limit();
        if n == 0 || n > limit / 4 {
            return (part_path.to_path_buf(), false);
        }
        let mut kept = st.clone();
        if kept.format.is_empty() {
            kept.format = "mp3".to_string();
        }
        kept.size = n as i64;
        if !Self::keepable(&kept.level, &kept.format) {
            return (part_path.to_path_buf(), false);
        }
        let key = Self::cache_key(id, &kept.level);
        let Ok(meta_bytes) = serde_json::to_vec(&kept) else {
            return (part_path.to_path_buf(), false);
        };
        let audio_path = self.dir.join(format!("{key}.{}", kept.format));
        if replace_file(part_path, &audio_path).is_err() {
            return (part_path.to_path_buf(), false);
        }
        if let Some(pub_set) = self.published.lock().as_mut() {
            pub_set.insert(audio_path.clone());
        }
        let _ = write_atomic(&self.dir.join(format!("{key}.json")), &meta_bytes);
        (audio_path, true)
    }

    /// Starts streaming `st.url` into the cache (or a delete-on-close temp file / 64 MiB memory).
    pub fn download_stream(
        self: &Arc<Self>,
        rt: &tokio::runtime::Handle,
        client: Client,
        id: i64,
        st: &StreamInfo,
    ) -> Arc<Download> {
        if let Some((part_file, part_path)) = self.part(st) {
            let cache = Arc::clone(self);
            let stream_clone = st.clone();
            let keep_cb = Box::new(move |file: File, path: PathBuf, n: u64| {
                let res = cache.keep_open(id, &stream_clone, file, path, n);
                if let Ok((_, Some(ref final_path), true)) = res {
                    cache.queue_prune(Some(final_path.clone()), n, true);
                }
                res
            });
            return Download::start_http(
                rt,
                client,
                st.url.clone(),
                st.size.max(0) as u64,
                Some((part_file, part_path)),
                Some(keep_cb),
            );
        }

        let temp = temporary_download_file().ok();
        Download::start_http(
            rt,
            client,
            st.url.clone(),
            st.size.max(0) as u64,
            temp,
            None,
        )
    }

    // --- Covers & Lyrics & JSON Assets ---

    pub fn lookup_cover(&self, url: &str) -> Option<Vec<u8>> {
        if url.is_empty() {
            return None;
        }
        let path = self.cover_path(url);
        let (data, mtime) = read_file_with_modtime(&path).ok()?;
        if data.is_empty() {
            return None;
        }
        if let Some(m) = mtime {
            touch_lru(&path, m);
        }
        Some(data)
    }

    pub fn keep_cover(self: &Arc<Self>, url: &str, data: &[u8]) -> bool {
        if url.is_empty() || data.is_empty() {
            return false;
        }
        let path = self.cover_path(url);
        if self.write_asset(&path, data) {
            self.schedule_prune(Some(path), data.len() as u64);
            true
        } else {
            false
        }
    }

    pub fn drop_cover(&self, url: &str) {
        if !url.is_empty() {
            let _ = fs::remove_file(long_path(&self.cover_path(url)));
        }
    }

    pub fn lookup_lyrics(&self, id: i64) -> Option<CachedLyrics> {
        if id <= 0 {
            return None;
        }
        self.lookup_json(&self.lyric_path(id))
    }

    pub fn keep_lyrics(self: &Arc<Self>, id: i64, lyrics: &CachedLyrics) -> bool {
        if id <= 0 {
            return false;
        }
        self.keep_json(&self.lyric_path(id), lyrics)
    }

    pub fn lookup_playlist(&self, id: i64) -> Option<(Playlist, Option<DateTime<Utc>>)> {
        if id <= 0 {
            return None;
        }
        let cached: CachedPlaylist = self.lookup_json(&self.playlist_path(id))?;
        if cached.playlist.id != id {
            return None;
        }
        Some((cached.playlist, cached.cached_at))
    }

    pub fn keep_playlist(self: &Arc<Self>, pl: &Playlist) -> bool {
        if pl.id <= 0 {
            return false;
        }
        let val = CachedPlaylist {
            playlist: pl.clone(),
            cached_at: Some(Utc::now()),
        };
        self.keep_json(&self.playlist_path(pl.id), &val)
    }

    pub fn drop_playlist(&self, id: i64) {
        if id > 0 {
            let _ = fs::remove_file(long_path(&self.playlist_path(id)));
        }
    }

    pub fn lookup_user_playlists(&self, uid: i64) -> Option<CachedUserPlaylists> {
        if uid <= 0 {
            return None;
        }
        self.lookup_json(&self.user_playlists_path(uid))
    }

    pub fn keep_user_playlists(
        self: &Arc<Self>,
        uid: i64,
        made: Vec<Playlist>,
        saved: Vec<Playlist>,
    ) -> bool {
        if uid <= 0 {
            return false;
        }
        let val = CachedUserPlaylists {
            made,
            saved,
            cached_at: Some(Utc::now()),
        };
        self.keep_json(&self.user_playlists_path(uid), &val)
    }

    pub fn drop_user_playlists(&self, uid: i64) {
        if uid > 0 {
            let _ = fs::remove_file(long_path(&self.user_playlists_path(uid)));
        }
    }

    pub fn lookup_liked_ids(&self, uid: i64) -> Option<CachedLikedIds> {
        if uid <= 0 {
            return None;
        }
        self.lookup_json(&self.liked_ids_path(uid))
    }

    pub fn keep_liked_ids(self: &Arc<Self>, uid: i64, ids: Vec<i64>) -> bool {
        if uid <= 0 {
            return false;
        }
        let val = CachedLikedIds {
            ids,
            cached_at: Some(Utc::now()),
        };
        self.keep_json(&self.liked_ids_path(uid), &val)
    }

    pub fn lookup_purchased_songs(&self, uid: i64) -> Option<CachedPurchasedSongs> {
        if uid <= 0 {
            return None;
        }
        self.lookup_json(&self.purchased_songs_path(uid))
    }

    pub fn keep_purchased_songs(
        self: &Arc<Self>,
        uid: i64,
        songs: Vec<Track>,
        more: bool,
    ) -> bool {
        if uid <= 0 {
            return false;
        }
        let val = CachedPurchasedSongs {
            songs,
            more,
            cached_at: Some(Utc::now()),
        };
        self.keep_json(&self.purchased_songs_path(uid), &val)
    }

    pub fn lookup_purchased_albums(&self, uid: i64) -> Option<CachedPurchasedAlbums> {
        if uid <= 0 {
            return None;
        }
        self.lookup_json(&self.purchased_albums_path(uid))
    }

    pub fn keep_purchased_albums(
        self: &Arc<Self>,
        uid: i64,
        albums: Vec<AlbumProfile>,
        more: bool,
    ) -> bool {
        if uid <= 0 {
            return false;
        }
        let val = CachedPurchasedAlbums {
            albums,
            more,
            cached_at: Some(Utc::now()),
        };
        self.keep_json(&self.purchased_albums_path(uid), &val)
    }

    pub fn drop_purchased(&self, uid: i64) {
        if uid > 0 {
            let _ = fs::remove_file(long_path(&self.purchased_songs_path(uid)));
            let _ = fs::remove_file(long_path(&self.purchased_albums_path(uid)));
        }
    }

    pub fn lookup_home_catalog(&self) -> Option<CachedHomeCatalog> {
        self.lookup_json(&self.home_catalog_path())
    }

    pub fn keep_home_catalog(self: &Arc<Self>, catalog: &CachedHomeCatalog) -> bool {
        self.keep_json(&self.home_catalog_path(), catalog)
    }

    pub fn lookup_home_feed(&self, uid: i64) -> Option<CachedHomeFeed> {
        if uid < 0 {
            return None;
        }
        self.lookup_json(&self.home_feed_path(uid))
    }

    pub fn keep_home_feed(self: &Arc<Self>, uid: i64, feed: &CachedHomeFeed) -> bool {
        if uid < 0 {
            return false;
        }
        self.keep_json(&self.home_feed_path(uid), feed)
    }

    fn lookup_json<T: DeserializeOwned>(&self, path: &Path) -> Option<T> {
        let (data, mtime) = read_file_with_modtime(path).ok()?;
        let val: T = serde_json::from_slice(&data).ok()?;
        if let Some(m) = mtime {
            touch_lru(path, m);
        }
        Some(val)
    }

    fn keep_json<T: Serialize>(self: &Arc<Self>, path: &Path, val: &T) -> bool {
        let Ok(bytes) = serde_json::to_vec(val) else {
            return false;
        };
        if self.write_asset(path, &bytes) {
            self.schedule_prune(Some(path.to_path_buf()), bytes.len() as u64);
            true
        } else {
            false
        }
    }

    fn write_asset(&self, path: &Path, data: &[u8]) -> bool {
        let limit = self.current_limit();
        if limit == 0 || (data.len() as u64) > limit / 4 {
            return false;
        }
        write_atomic(path, data).is_ok()
    }

    pub fn size(&self) -> u64 {
        self.scan_items(false).iter().map(|i| i.size).sum()
    }

    pub fn clear(&self) {
        {
            let mut st = self.mu.lock();
            st.pending_bytes = 0;
            st.prune_again = false;
            while st.prune_active {
                self.prune_cv.wait(&mut st);
            }
        }
        self.with_scan(|| {
            for item in self.scan_items(false) {
                self.remove_scanned(&item, false);
            }
        });
    }

    pub fn wait(&self) {
        let mut st = self.mu.lock();
        while st.prune_active {
            self.prune_cv.wait(&mut st);
        }
    }

    pub fn schedule_prune(self: &Arc<Self>, keep: Option<PathBuf>, added: u64) {
        self.queue_prune(keep, added, false);
    }

    pub fn queue_prune(self: &Arc<Self>, keep: Option<PathBuf>, added: u64, force: bool) {
        let now = SystemTime::now();
        let mut st = self.mu.lock();
        st.pending_bytes = st.pending_bytes.saturating_add(added);
        if keep.is_some() {
            st.prune_keep = keep;
        }
        let batch = if st.limit > 0 {
            let min_b = MIN_PRUNE_BATCH.min((st.limit / 4).max(1));
            (st.limit / 8).max(min_b).min(MAX_PRUNE_BATCH)
        } else {
            0
        };
        let due = force
            || st.pending_bytes >= batch
            || st.last_prune.is_none()
            || st
                .last_prune
                .and_then(|t| now.duration_since(t).ok())
                .is_some_and(|d| d >= PRUNE_INTERVAL);
        if !due {
            return;
        }
        if st.prune_active {
            st.prune_again = true;
            return;
        }
        st.prune_active = true;
        st.pending_bytes = 0;
        st.last_prune = Some(now);
        let initial_target = st.prune_keep.clone();
        drop(st);

        let cache = Arc::clone(self);
        std::thread::spawn(move || {
            let mut target = initial_target;
            loop {
                cache.prune(target.as_deref());
                let mut st = cache.mu.lock();
                if !st.prune_again {
                    st.prune_active = false;
                    cache.prune_cv.notify_all();
                    return;
                }
                st.prune_again = false;
                st.pending_bytes = 0;
                st.last_prune = Some(SystemTime::now());
                target = st.prune_keep.clone();
            }
        });
    }

    pub fn prune(&self, keep: Option<&Path>) {
        self.with_scan(|| {
            let (limit, drop_parts) = {
                let mut st = self.mu.lock();
                let now = SystemTime::now();
                let drop_parts = st
                    .last_drop_part
                    .and_then(|t| now.duration_since(t).ok())
                    .map_or(true, |d| d >= PART_SWEEP_INTERVAL);
                if drop_parts {
                    st.last_drop_part = Some(now);
                }
                (st.limit, drop_parts)
            };

            let mut items = self.scan_items(drop_parts);
            let mut total: u64 = items.iter().map(|i| i.size).sum();
            if total > limit {
                items.sort_by_key(|i| i.used);
                for item in items {
                    if total <= limit {
                        break;
                    }
                    if keep.is_some_and(|k| k == item.path.as_path()) {
                        continue;
                    }
                    if self.remove_scanned(&item, true) {
                        total = total.saturating_sub(item.size);
                    }
                }
            }
        });
    }

    pub fn begin_scan(&self) {
        let _prune_guard = self.prune_mu.lock();
        *self.published.lock() = Some(HashSet::new());
    }

    pub fn end_scan(&self) {
        let _prune_guard = self.prune_mu.lock();
        *self.published.lock() = None;
    }

    pub fn with_scan<R>(&self, f: impl FnOnce() -> R) -> R {
        let _scan_guard = self.scan_mu.lock();
        self.begin_scan();
        let res = f();
        self.end_scan();
        res
    }

    pub(crate) fn remove_scanned(&self, item: &CachedItem, check_usage: bool) -> bool {
        let _prune_guard = self.prune_mu.lock();
        if self
            .published
            .lock()
            .as_ref()
            .is_some_and(|set| set.contains(&item.path))
        {
            return false;
        }
        if check_usage {
            if let Ok(meta) = fs::metadata(long_path(&item.path)) {
                let mtime_changed = meta.modified().ok() != Some(item.used);
                if mtime_changed || meta.len() != item.size {
                    return false;
                }
            }
        }
        self.remove_item(item)
    }

    fn remove_item(&self, item: &CachedItem) -> bool {
        if let Err(e) = fs::remove_file(long_path(&item.path)) {
            if e.kind() != io::ErrorKind::NotFound {
                return false;
            }
        }
        if item.is_song {
            let meta_path = item.path.with_extension("json");
            let _ = fs::remove_file(long_path(&meta_path));
        }
        true
    }

    pub(crate) fn scan_songs(&self, drop_old_parts: bool) -> Vec<CachedItem> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(long_path(&self.dir)) else {
            return out;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
            if drop_old_parts && ext == "part" {
                self.drop_old_part(&entry);
                continue;
            }
            if ext != "mp3" && ext != "flac" {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    out.push(CachedItem {
                        path,
                        size: meta.len(),
                        used: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        is_song: true,
                    });
                }
            }
        }
        out
    }

    fn scan_items(&self, drop_old_parts: bool) -> Vec<CachedItem> {
        let mut out = self.scan_songs(drop_old_parts);
        for (sub, ext) in [
            (COVERS_SUBDIR, "img"),
            (LYRICS_SUBDIR, "json"),
            (PLAYLISTS_SUBDIR, "json"),
            (PURCHASED_SUBDIR, "json"),
            (HOME_SUBDIR, "json"),
        ] {
            self.append_dir_items(&mut out, &self.dir.join(sub), ext, drop_old_parts);
        }
        out
    }

    fn append_dir_items(
        &self,
        out: &mut Vec<CachedItem>,
        dir: &Path,
        want_ext: &str,
        drop_old_parts: bool,
    ) {
        let Ok(entries) = fs::read_dir(long_path(dir)) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
            if drop_old_parts && ext == "part" {
                self.drop_old_part(&entry);
                continue;
            }
            if ext != want_ext {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    out.push(CachedItem {
                        path,
                        size: meta.len(),
                        used: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        is_song: false,
                    });
                }
            }
        }
    }

    fn drop_old_part(&self, entry: &fs::DirEntry) {
        if let Ok(meta) = entry.metadata() {
            if let Ok(mtime) = meta.modified() {
                if SystemTime::now()
                    .duration_since(mtime)
                    .is_ok_and(|d| d > Duration::from_secs(3600))
                {
                    let _prune_guard = self.prune_mu.lock();
                    let _ = fs::remove_file(long_path(&entry.path()));
                }
            }
        }
    }
}

pub fn touch_lru(path: &Path, mod_time: SystemTime) {
    if SystemTime::now()
        .duration_since(mod_time)
        .is_ok_and(|d| d < LRU_TOUCH_INTERVAL)
    {
        return;
    }
    if let Ok(file) = OpenOptions::new().write(true).open(long_path(path)) {
        let _ = file.set_modified(SystemTime::now());
    }
}

fn read_file_with_modtime(path: &Path) -> io::Result<(Vec<u8>, Option<SystemTime>)> {
    let mut file = File::open(long_path(path))?;
    let mod_time = file.metadata().ok().and_then(|m| m.modified().ok());
    let mut data = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut data)?;
    Ok((data, mod_time))
}

#[cfg(target_os = "windows")]
pub(crate) fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    let lp_from = long_path(from);
    let lp_to = long_path(to);
    if fs::rename(&lp_from, &lp_to).is_ok() {
        return Ok(());
    }
    let _ = fs::remove_file(&lp_to);
    fs::rename(&lp_from, &lp_to)
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}
