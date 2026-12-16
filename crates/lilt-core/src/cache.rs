use std::collections::{HashMap, VecDeque};
use std::fs;
use std::hash::Hash;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::atomic::write_json_compact_atomic;
use crate::error::Result;
use crate::models::{
    deserialize_null_default, AlbumProfile, ChartLine, LyricPayload, Playlist, SongShelf, Track,
};

/// Preserves preview tracks on home charts (`player.CachedChart` in Go).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CachedChart {
    #[serde(default)]
    pub playlist: Playlist,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub preview: Vec<ChartLine>,
}

/// Home public catalog cache (`home/catalog.json`; Go PascalCase field names).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CachedHomeCatalog {
    #[serde(rename = "Featured", default, deserialize_with = "deserialize_null_default")]
    pub featured: Vec<Playlist>,
    #[serde(rename = "FeaturedAt", default)]
    pub featured_at: Option<DateTime<Utc>>,
    #[serde(rename = "Charts", default, deserialize_with = "deserialize_null_default")]
    pub charts: Vec<CachedChart>,
    #[serde(rename = "ChartsAt", default)]
    pub charts_at: Option<DateTime<Utc>>,
}

/// Home user feed cache (`home/user-<uid>.json` or `home/guest.json`; Go PascalCase field names).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CachedHomeFeed {
    #[serde(rename = "Daily", default, deserialize_with = "deserialize_null_default")]
    pub daily: Vec<Track>,
    #[serde(rename = "DailyAt", default)]
    pub daily_at: Option<DateTime<Utc>>,
    #[serde(
        rename = "RecPlaylists",
        default,
        deserialize_with = "deserialize_null_default"
    )]
    pub rec_playlists: Vec<Playlist>,
    #[serde(rename = "RecPlaylistsAt", default)]
    pub rec_playlists_at: Option<DateTime<Utc>>,
    #[serde(
        rename = "SongShelves",
        default,
        deserialize_with = "deserialize_null_default"
    )]
    pub song_shelves: Vec<SongShelf>,
    #[serde(rename = "SongShelvesAt", default)]
    pub song_shelves_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedLikedIds {
    #[serde(rename = "IDs", default, deserialize_with = "deserialize_null_default")]
    pub ids: Vec<i64>,
    #[serde(rename = "CachedAt", default)]
    pub cached_at: Option<DateTime<Utc>>,
}

/// Track raw lyric payloads on disk (`lyrics/<id>.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedLyrics {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lrc: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub translation: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub timed: String,
}

impl From<LyricPayload> for CachedLyrics {
    fn from(p: LyricPayload) -> Self {
        Self {
            lrc: p.lrc,
            translation: p.translation,
            timed: p.word_timed,
        }
    }
}

impl From<CachedLyrics> for LyricPayload {
    fn from(c: CachedLyrics) -> Self {
        Self {
            lrc: c.lrc,
            translation: c.translation,
            word_timed: c.timed,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CachedPlaylist {
    #[serde(default)]
    pub playlist: Playlist,
    #[serde(rename = "cachedAt", default)]
    pub cached_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CachedUserPlaylists {
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub made: Vec<Playlist>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub saved: Vec<Playlist>,
    #[serde(rename = "cachedAt", default)]
    pub cached_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CachedPurchasedSongs {
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub songs: Vec<Track>,
    #[serde(default)]
    pub more: bool,
    #[serde(rename = "cachedAt", default)]
    pub cached_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CachedPurchasedAlbums {
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub albums: Vec<AlbumProfile>,
    #[serde(default)]
    pub more: bool,
    #[serde(rename = "cachedAt", default)]
    pub cached_at: Option<DateTime<Utc>>,
}

// --- In-memory LRU bounds matching Go playlist_cache.go & page_cache.go ---

pub const MAX_CACHED_PLAYLISTS: usize = 8;
pub const MAX_CACHED_PLAYLIST_TRACKS: usize = 3000;
pub const MAX_CACHED_SEARCHES: usize = 16;
pub const MAX_CACHED_ARTISTS: usize = 24;
pub const MAX_CACHED_ALBUMS: usize = 32;
pub const MAX_CACHED_USERS: usize = 16;
pub const MAX_CACHED_SQUARE_CATS: usize = 12;

/// Bounded LRU cache matching Go `page_cache.go` (`trimCacheMap`).
#[derive(Debug, Clone)]
pub struct PageCacheLru<K: Eq + Hash + Clone, V> {
    limit: usize,
    order: VecDeque<K>,
    entries: HashMap<K, V>,
}

impl<K: Eq + Hash + Clone, V> PageCacheLru<K, V> {
    pub fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            order: VecDeque::new(),
            entries: HashMap::new(),
        }
    }

    pub fn get(&mut self, key: &K) -> Option<&V> {
        if self.entries.contains_key(key) {
            self.touch(key);
        }
        self.entries.get(key)
    }

    pub fn peek(&self, key: &K) -> Option<&V> {
        self.entries.get(key)
    }

    pub fn insert(&mut self, key: K, value: V, pinned: Option<&K>) {
        self.entries.insert(key.clone(), value);
        self.touch(&key);
        self.evict(pinned);
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        self.order.retain(|k| k != key);
        self.entries.remove(key)
    }

    pub fn clear(&mut self) {
        self.order.clear();
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn touch(&mut self, key: &K) {
        self.order.retain(|k| k != key);
        self.order.push_back(key.clone());
    }

    fn evict(&mut self, pinned: Option<&K>) {
        while self.entries.len() > self.limit {
            let pos = self
                .order
                .iter()
                .position(|k| pinned.map_or(true, |p| p != k));
            let Some(idx) = pos else {
                break;
            };
            if let Some(evicted) = self.order.remove(idx) {
                self.entries.remove(&evicted);
            }
        }
    }
}

/// Disk-backed metadata cache helpers compatible with Go `internal/player/cache.go`.
pub fn load_home_catalog(cache_dir: &Path) -> Result<Option<CachedHomeCatalog>> {
    read_json_opt(&cache_dir.join("home").join("catalog.json"))
}

pub fn save_home_catalog(cache_dir: &Path, catalog: &CachedHomeCatalog) -> Result<()> {
    write_json_compact_atomic(&cache_dir.join("home").join("catalog.json"), catalog)
}

pub fn load_home_feed(cache_dir: &Path, uid: i64) -> Result<Option<CachedHomeFeed>> {
    let name = if uid > 0 {
        format!("user-{uid}.json")
    } else {
        "guest.json".to_string()
    };
    read_json_opt(&cache_dir.join("home").join(name))
}

pub fn save_home_feed(cache_dir: &Path, uid: i64, feed: &CachedHomeFeed) -> Result<()> {
    let name = if uid > 0 {
        format!("user-{uid}.json")
    } else {
        "guest.json".to_string()
    };
    write_json_compact_atomic(&cache_dir.join("home").join(name), feed)
}

pub fn load_cached_playlist(cache_dir: &Path, id: i64) -> Result<Option<CachedPlaylist>> {
    read_json_opt(&cache_dir.join("playlists").join(format!("{id}.json")))
}

pub fn save_cached_playlist(cache_dir: &Path, pl: &CachedPlaylist) -> Result<()> {
    write_json_compact_atomic(
        &cache_dir
            .join("playlists")
            .join(format!("{}.json", pl.playlist.id)),
        pl,
    )
}

fn read_json_opt<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}
