//! Bounded LRU media identity registry (tracks=20k, albums=10k, artists=5k)
//! plus per-account private owned playlist routing (never evicted by LRU browsing).

use std::collections::{HashMap, VecDeque};

use lilt_core::{Album, AlbumProfile, Artist, Loudness, Track};
use parking_lot::{Mutex, RwLock};

pub const REMEMBERED_TRACK_LIMIT: usize = 20_000;
pub const REMEMBERED_ALBUM_LIMIT: usize = 10_000;
pub const REMEMBERED_ARTIST_LIMIT: usize = 5_000;
const REGISTRATION_BATCH: usize = 256;

#[derive(Debug, Clone)]
pub struct RememberedTrack {
    pub mid: String,
    pub media_mid: String,
    pub name: String,
    pub artists: Vec<Artist>,
    pub album: Album,
    pub duration_ms: i64,
    pub size128: i64,
    pub size320: i64,
    pub size_hires: i64,
    pub size_flac: i64,
    pub volume: Option<Loudness>,
    pub needs_details: bool,
}

#[derive(Debug)]
pub struct MediaLru<T> {
    limit: usize,
    entries: HashMap<i64, T>,
    order: VecDeque<i64>,
}

impl<T: Clone> MediaLru<T> {
    pub fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn put(&mut self, id: i64, value: T) {
        if let Some(existing) = self.entries.get_mut(&id) {
            *existing = value;
            self.touch(id);
            return;
        }
        if self.order.len() >= self.limit {
            if let Some(oldest_id) = self.order.pop_back() {
                self.entries.remove(&oldest_id);
            }
        }
        self.entries.insert(id, value);
        self.order.push_front(id);
    }

    pub fn get(&mut self, id: i64) -> Option<T> {
        let value = self.entries.get(&id)?.clone();
        self.touch(id);
        Some(value)
    }

    pub fn remove(&mut self, id: i64) -> Option<T> {
        let val = self.entries.remove(&id)?;
        if let Some(pos) = self.order.iter().position(|&x| x == id) {
            self.order.remove(pos);
        }
        Some(val)
    }

    fn touch(&mut self, id: i64) {
        if self.order.front() == Some(&id) {
            return;
        }
        if let Some(pos) = self.order.iter().position(|&x| x == id) {
            self.order.remove(pos);
        }
        self.order.push_front(id);
    }
}

#[derive(Debug)]
struct RegistryInner {
    tracks: MediaLru<RememberedTrack>,
    albums: MediaLru<Album>,
    artists: MediaLru<Artist>,
}

#[derive(Debug)]
pub struct MediaRegistry {
    inner: Mutex<RegistryInner>,
    owned_playlists: RwLock<HashMap<i64, String>>,
}

impl Default for MediaRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaRegistry {
    pub fn new() -> Self {
        Self::with_limits(
            REMEMBERED_TRACK_LIMIT,
            REMEMBERED_ALBUM_LIMIT,
            REMEMBERED_ARTIST_LIMIT,
        )
    }

    pub fn with_limits(track_limit: usize, album_limit: usize, artist_limit: usize) -> Self {
        Self {
            inner: Mutex::new(RegistryInner {
                tracks: MediaLru::new(track_limit),
                albums: MediaLru::new(album_limit),
                artists: MediaLru::new(artist_limit),
            }),
            owned_playlists: RwLock::new(HashMap::new()),
        }
    }

    pub fn remember_owned_playlist(&self, id: i64, music_id: &str) {
        if id <= 0 || music_id.is_empty() {
            return;
        }
        self.owned_playlists
            .write()
            .insert(id, music_id.to_string());
    }

    pub fn is_owned_playlist(&self, id: i64, music_id: &str, music_key: &str, encrypt_uin: &str) -> bool {
        if music_key.is_empty() || encrypt_uin.is_empty() {
            return false;
        }
        self.owned_playlists
            .read()
            .get(&id)
            .is_some_and(|owner| owner == music_id)
    }

    pub fn remember_tracks(&self, tracks: &[Track]) {
        for batch in tracks.chunks(REGISTRATION_BATCH) {
            let mut inner = self.inner.lock();
            for t in batch {
                if t.id > 0 && !t.mid.is_empty() {
                    inner.tracks.put(
                        t.id,
                        RememberedTrack {
                            mid: t.mid.clone(),
                            media_mid: t.media_mid.clone(),
                            name: t.name.clone(),
                            artists: t.artists.clone(),
                            album: t.album.clone(),
                            duration_ms: t.duration_ms,
                            size128: t.size128,
                            size320: t.size320,
                            size_hires: t.size_hires,
                            size_flac: t.size_flac,
                            volume: t.volume,
                            needs_details: t.needs_details,
                        },
                    );
                }
                if t.album.id > 0 && !t.album.mid.is_empty() {
                    inner.albums.put(t.album.id, t.album.clone());
                }
                for a in &t.artists {
                    if a.id > 0 && !a.mid.is_empty() {
                        inner.artists.put(a.id, a.clone());
                    }
                }
            }
        }
    }

    pub fn remember_albums(&self, albums: &[AlbumProfile]) {
        for batch in albums.chunks(REGISTRATION_BATCH) {
            let mut inner = self.inner.lock();
            for al in batch {
                if al.album.id > 0 && !al.album.mid.is_empty() {
                    inner.albums.put(al.album.id, al.album.clone());
                }
                for a in &al.artists {
                    if a.id > 0 && !a.mid.is_empty() {
                        inner.artists.put(a.id, a.clone());
                    }
                }
            }
        }
    }

    pub fn put_artist(&self, artist: Artist) {
        if artist.id > 0 && !artist.mid.is_empty() {
            self.inner.lock().artists.put(artist.id, artist);
        }
    }

    pub fn put_album(&self, album: Album) {
        if album.id > 0 && !album.mid.is_empty() {
            self.inner.lock().albums.put(album.id, album);
        }
    }

    pub fn known_track(&self, id: i64) -> Option<Track> {
        let mut inner = self.inner.lock();
        let t = inner.tracks.get(id)?;
        Some(Track {
            id,
            mid: t.mid,
            media_mid: t.media_mid,
            name: t.name,
            artists: t.artists,
            album: t.album,
            duration_ms: t.duration_ms,
            size128: t.size128,
            size320: t.size320,
            size_hires: t.size_hires,
            size_flac: t.size_flac,
            volume: t.volume,
            needs_details: t.needs_details,
            ..Default::default()
        })
    }

    pub fn known_artist(&self, id: i64) -> Option<Artist> {
        self.inner.lock().artists.get(id)
    }

    pub fn artist_mid(&self, id: i64) -> String {
        self.known_artist(id).map(|a| a.mid).unwrap_or_default()
    }

    pub fn album_mid(&self, id: i64) -> String {
        self.inner
            .lock()
            .albums
            .get(id)
            .map(|a| a.mid)
            .unwrap_or_default()
    }

    pub fn forget_track(&self, id: i64) {
        self.inner.lock().tracks.remove(id);
    }
}
