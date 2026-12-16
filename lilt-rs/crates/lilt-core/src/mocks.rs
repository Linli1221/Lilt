use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use parking_lot::Mutex;
use tokio::sync::watch;

use crate::error::{LiltError, Result};
use crate::models::{
    AlbumProfile, ArtistProfile, CategoryGroup, CategoryInfo, CategoryPlaylistsPage, CommentsPage,
    FmMode, HotSearchItem, Loudness, LyricFrameSnapshot, LyricPayload, Membership, MemoryStats,
    PlaybackSession, PlaybackSnapshot, Playlist, ProcessCpuStats, Profile, QrCodeChallenge,
    QrLoginKind, QrPollResult, RepeatMode, SearchResult, SearchSource, SearchType, SongShelf,
    SquareFeedPage, SquareTab, StreamInfo, Suggestions, Track, UpdateProgress, UpdateRelease, User,
};
use crate::settings::{LyricsMode, Settings, VolumeBalanceMode};
use crate::traits::{
    AudioEngine, LyricsOverlayBridge, MusicApi, RadioFeedFn, UpdaterService, WinShellBridge,
};
use crate::window_state::WindowState;

#[derive(Debug, Default)]
pub struct MockMusicApi {
    pub profile: Mutex<Option<Profile>>,
    pub tracks: Mutex<Vec<Track>>,
    pub playlists: Mutex<Vec<Playlist>>,
}

#[async_trait]
impl MusicApi for MockMusicApi {
    async fn restore_session(&self) -> Result<Option<Profile>> {
        Ok(self.profile.lock().clone())
    }
    async fn start_qr_login(&self, kind: QrLoginKind) -> Result<QrCodeChallenge> {
        Ok(QrCodeChallenge {
            token: "mock-token".into(),
            kind,
            png_bytes: Vec::new(),
        })
    }
    async fn poll_qr_login(&self, _token: &str) -> Result<QrPollResult> {
        Ok(QrPollResult::default())
    }
    async fn logout(&self) -> Result<()> {
        *self.profile.lock() = None;
        Ok(())
    }
    async fn current_profile(&self) -> Option<Profile> {
        self.profile.lock().clone()
    }
    async fn user_membership(&self) -> Result<Membership> {
        Ok(Membership::Free)
    }
    async fn featured_playlists(&self, _limit: usize) -> Result<Vec<Playlist>> {
        Ok(self.playlists.lock().clone())
    }
    async fn charts(&self) -> Result<Vec<Playlist>> {
        Ok(self.playlists.lock().clone())
    }
    async fn daily_recommend(&self) -> Result<Vec<Track>> {
        Ok(self.tracks.lock().clone())
    }
    async fn recommended_playlists(&self) -> Result<Vec<Playlist>> {
        Ok(self.playlists.lock().clone())
    }
    async fn recommended_song_shelves(&self) -> Result<Vec<SongShelf>> {
        Ok(Vec::new())
    }
    async fn playlist_square_tabs(&self) -> Result<Vec<SquareTab>> {
        Ok(Vec::new())
    }
    async fn playlist_all_tags(&self) -> Result<Vec<CategoryGroup>> {
        Ok(Vec::new())
    }
    async fn playlist_square_feed(
        &self,
        _from: usize,
        _size: usize,
        _include_head: bool,
    ) -> Result<SquareFeedPage> {
        Ok(SquareFeedPage::default())
    }
    async fn category_basic(&self, category_id: i64) -> Result<CategoryInfo> {
        Ok(CategoryInfo {
            id: category_id,
            ..Default::default()
        })
    }
    async fn category_playlists(
        &self,
        _category_id: i64,
        _title_id: i64,
        _page: usize,
        _last_id: &str,
        _size: usize,
        _ai: bool,
    ) -> Result<CategoryPlaylistsPage> {
        Ok(CategoryPlaylistsPage::default())
    }
    async fn category_play_tracks(&self, _category_id: i64, _ai: bool) -> Result<Vec<Track>> {
        Ok(self.tracks.lock().clone())
    }
    async fn user_playlists(&self, _uid: i64) -> Result<(Vec<Playlist>, Vec<Playlist>)> {
        Ok((self.playlists.lock().clone(), Vec::new()))
    }
    async fn liked_song_ids(&self, _uid: i64) -> Result<Vec<i64>> {
        Ok(Vec::new())
    }
    async fn like_song(&self, _track_id: i64, _like: bool) -> Result<()> {
        Ok(())
    }
    async fn liked_albums(&self, _limit: usize, _offset: usize) -> Result<(Vec<AlbumProfile>, bool)> {
        Ok((Vec::new(), false))
    }
    async fn like_album(&self, _album_id: i64, _like: bool) -> Result<()> {
        Ok(())
    }
    async fn playlist_detail(&self, id: i64) -> Result<Playlist> {
        if let Some(pl) = self.playlists.lock().iter().find(|p| p.id == id).cloned() {
            return Ok(pl);
        }
        Ok(Playlist {
            id,
            tracks: self.tracks.lock().clone(),
            ..Default::default()
        })
    }
    async fn create_playlist(&self, name: &str) -> Result<Playlist> {
        Ok(Playlist {
            id: 1,
            name: name.to_string(),
            ..Default::default()
        })
    }
    async fn delete_playlist(&self, _id: i64) -> Result<()> {
        Ok(())
    }
    async fn rename_playlist(&self, _id: i64, _name: &str) -> Result<()> {
        Ok(())
    }
    async fn add_to_playlist(&self, _playlist_id: i64, _track_ids: &[i64]) -> Result<()> {
        Ok(())
    }
    async fn remove_from_playlist(&self, _playlist_id: i64, _track_ids: &[i64]) -> Result<()> {
        Ok(())
    }
    async fn subscribe_playlist(&self, _playlist_id: i64, _subscribe: bool) -> Result<()> {
        Ok(())
    }
    async fn artist_detail(&self, id: i64) -> Result<ArtistProfile> {
        let mut ap = ArtistProfile::default();
        ap.artist.id = id;
        Ok(ap)
    }
    async fn album_detail(&self, id: i64) -> Result<AlbumProfile> {
        let mut ap = AlbumProfile::default();
        ap.album.id = id;
        Ok(ap)
    }
    async fn user_detail(&self, id: i64) -> Result<User> {
        Ok(User {
            user_id: id,
            ..Default::default()
        })
    }
    async fn purchased_songs(&self, _limit: usize, _offset: usize) -> Result<(Vec<Track>, bool)> {
        Ok((Vec::new(), false))
    }
    async fn purchased_albums(
        &self,
        _limit: usize,
        _offset: usize,
    ) -> Result<(Vec<AlbumProfile>, bool)> {
        Ok((Vec::new(), false))
    }
    async fn personal_fm(&self, _mode: FmMode) -> Result<Vec<Track>> {
        Ok(self.tracks.lock().clone())
    }
    async fn search_page(
        &self,
        _query: &str,
        _kind: SearchType,
        _limit: usize,
        _offset: usize,
        _source: SearchSource,
    ) -> Result<SearchResult> {
        Ok(SearchResult::default())
    }
    async fn hot_search(&self) -> Result<Vec<HotSearchItem>> {
        Ok(Vec::new())
    }
    async fn search_suggest(&self, _query: &str) -> Result<Suggestions> {
        Ok(Suggestions::default())
    }
    async fn thread_comments(
        &self,
        _thread_id: &str,
        _offset: usize,
        _limit: usize,
    ) -> Result<CommentsPage> {
        Ok(CommentsPage::default())
    }
    async fn track_stream_url(&self, _track: &Track, _level: &str) -> Result<StreamInfo> {
        Err(LiltError::Unavailable("mock stream unavailable".into()))
    }
    async fn track_lyrics(&self, _track: &Track) -> Result<LyricPayload> {
        Ok(LyricPayload::default())
    }
    async fn track_loudness(&self, _track: &Track) -> Result<Option<Loudness>> {
        Ok(None)
    }
    async fn track_detail(&self, id: i64) -> Result<Track> {
        Ok(Track {
            id,
            ..Default::default()
        })
    }
}

pub struct MockAudioEngine {
    tx: watch::Sender<PlaybackSnapshot>,
    cache_dir: Mutex<Option<PathBuf>>,
}

impl Default for MockAudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl MockAudioEngine {
    pub fn new() -> Self {
        let (tx, _) = watch::channel(PlaybackSnapshot {
            volume: 0.8,
            ..Default::default()
        });
        Self {
            tx,
            cache_dir: Mutex::new(None),
        }
    }

    fn update(&self, f: impl FnOnce(&mut PlaybackSnapshot)) {
        self.tx.send_modify(|s| {
            f(s);
            s.queue_version = s.queue_version.wrapping_add(1);
        });
    }
}

#[async_trait]
impl AudioEngine for MockAudioEngine {
    fn play_queue(&self, tracks: Vec<Track>, start_index: usize) {
        self.update(|s| {
            s.order = (0..tracks.len()).collect();
            s.queue = tracks;
            if s.queue.is_empty() {
                s.at = None;
                s.current = None;
                s.playing = false;
            } else {
                let idx = start_index.min(s.queue.len() - 1);
                s.at = Some(idx);
                s.current = Some(s.queue[idx].clone());
                s.duration_ms = s.current.as_ref().map_or(0, |t| t.duration_ms.max(0) as u64);
                s.position_ms = 0;
                s.playing = true;
            }
        });
    }

    fn play_track(&self, track: Track) {
        self.play_queue(vec![track], 0);
    }

    fn enqueue_next(&self, track: Track) {
        self.update(|s| {
            s.queue.push(track);
            let idx = s.queue.len() - 1;
            s.order.push(idx);
        });
    }

    fn toggle_play(&self) {
        self.tx.send_modify(|s| s.playing = !s.playing);
    }

    fn pause(&self) {
        self.tx.send_modify(|s| s.playing = false);
    }

    fn resume(&self) {
        self.tx.send_modify(|s| s.playing = true);
    }

    fn next(&self) {
        self.tx.send_modify(|s| {
            if let Some(at) = s.at {
                if at + 1 < s.order.len() {
                    s.at = Some(at + 1);
                    s.current = s.queue.get(s.order[at + 1]).cloned();
                    s.position_ms = 0;
                }
            }
        });
    }

    fn previous(&self) {
        self.tx.send_modify(|s| {
            if let Some(at) = s.at {
                if at > 0 {
                    s.at = Some(at - 1);
                    s.current = s.queue.get(s.order[at - 1]).cloned();
                    s.position_ms = 0;
                }
            }
        });
    }

    fn seek_ms(&self, position_ms: u64) {
        self.tx.send_modify(|s| s.position_ms = position_ms);
    }

    fn set_volume(&self, volume: f64) {
        self.tx
            .send_modify(|s| s.volume = volume.clamp(0.0, 1.0));
    }

    fn set_shuffle(&self, shuffle: bool) {
        self.tx.send_modify(|s| s.shuffle = shuffle);
    }

    fn set_repeat(&self, repeat: RepeatMode) {
        self.tx.send_modify(|s| s.repeat = repeat);
    }

    fn set_quality(&self, _quality: String) {}
    fn set_volume_balance(&self, _mode: VolumeBalanceMode) {}
    fn set_playback_fade(&self, _enabled: bool) {}
    fn attach_radio(&self, radio_id: String, _feed: Option<RadioFeedFn>) {
        self.tx.send_modify(|s| s.radio = radio_id);
    }

    fn snapshot(&self) -> PlaybackSnapshot {
        self.tx.borrow().clone()
    }

    fn subscribe(&self) -> watch::Receiver<PlaybackSnapshot> {
        self.tx.subscribe()
    }

    fn export_session(&self) -> Option<PlaybackSession> {
        let s = self.tx.borrow();
        let at = s.at?;
        Some(PlaybackSession {
            queue: s.queue.clone(),
            order: s.order.clone(),
            at: at as isize,
            shuffle: s.shuffle,
            repeat: s.repeat,
            position: s.position_ms as i64,
            radio: s.radio.clone(),
        })
    }

    fn restore_session(&self, session: PlaybackSession) {
        let n = session.queue.len();
        if n == 0 || session.order.len() != n || session.at < 0 || (session.at as usize) >= n {
            return;
        }
        self.tx.send_modify(|s| {
            s.queue = session.queue;
            s.order = session.order;
            let at = session.at as usize;
            s.at = Some(at);
            s.current = s.queue.get(s.order[at]).cloned();
            s.shuffle = session.shuffle;
            s.repeat = session.repeat;
            s.position_ms = session.position.max(0) as u64;
            s.radio = session.radio;
            s.playing = false;
        });
    }

    fn active_cache_path(&self) -> Option<PathBuf> {
        None
    }

    fn cache_directory(&self) -> Option<PathBuf> {
        self.cache_dir.lock().clone()
    }

    fn set_cache_limit_bytes(&self, _limit_bytes: u64) {}

    async fn suspend_for_cache_move(&self) -> Result<()> {
        self.pause();
        Ok(())
    }

    async fn resume_after_cache_move(&self, new_cache_dir: &Path) -> Result<()> {
        *self.cache_dir.lock() = Some(new_cache_dir.to_path_buf());
        Ok(())
    }

    async fn shutdown(&self, _fade: Duration) -> Result<()> {
        self.pause();
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct MockLyricsOverlayBridge {
    pub last_snapshot: Mutex<Option<LyricFrameSnapshot>>,
    pub desktop_locked: Mutex<bool>,
    pub dark_mode: Mutex<bool>,
}

impl LyricsOverlayBridge for MockLyricsOverlayBridge {
    fn sync_settings(&self, settings: &Settings) -> Result<()> {
        *self.desktop_locked.lock() = settings.desktop_lyrics_locked;
        Ok(())
    }
    fn update_lyrics(&self, snapshot: &LyricFrameSnapshot) -> Result<()> {
        *self.last_snapshot.lock() = Some(snapshot.clone());
        Ok(())
    }
    fn set_desktop_locked(&self, locked: bool) -> Result<()> {
        *self.desktop_locked.lock() = locked;
        Ok(())
    }
    fn set_cover_image(&self, _bytes: Option<&[u8]>) -> Result<()> {
        Ok(())
    }
    fn set_dark_mode(&self, dark: bool) -> Result<()> {
        *self.dark_mode.lock() = dark;
        Ok(())
    }
    fn shutdown(&self) {}
}

#[derive(Debug, Default)]
pub struct MockWinShellBridge {
    pub dark_theme: bool,
}

impl WinShellBridge for MockWinShellBridge {
    fn acquire_single_instance(&self, _app_id: &str) -> Result<bool> {
        Ok(true)
    }
    fn attach_main_window(&self, _hwnd: isize) -> Result<()> {
        Ok(())
    }
    fn update_thumbnail_bar(&self, _playing: bool, _can_prev: bool, _can_next: bool) -> Result<()> {
        Ok(())
    }
    fn init_tray(&self, _tooltip: &str) -> Result<()> {
        Ok(())
    }
    fn update_tray_state(
        &self,
        _playing: bool,
        _lyrics_enabled: bool,
        _lyrics_mode: LyricsMode,
    ) -> Result<()> {
        Ok(())
    }
    fn restore_window_bounds(&self, _hwnd: isize, _state: &WindowState) -> Result<()> {
        Ok(())
    }
    fn capture_window_bounds(&self, _hwnd: isize, prev: Option<&WindowState>) -> Result<WindowState> {
        Ok(prev.copied().unwrap_or_default())
    }
    fn system_uses_dark_theme(&self) -> bool {
        self.dark_theme
    }
    fn process_memory_stats(&self) -> Result<MemoryStats> {
        Ok(MemoryStats::default())
    }
    fn process_cpu_stats(&self) -> Result<ProcessCpuStats> {
        Ok(ProcessCpuStats::default())
    }
    fn shutdown(&self) {}
}

#[derive(Debug, Default)]
pub struct MockUpdaterService {
    pub enabled: bool,
    pub available: Mutex<Option<UpdateRelease>>,
}

#[async_trait]
impl UpdaterService for MockUpdaterService {
    fn enabled(&self) -> bool {
        self.enabled
    }
    async fn check(&self) -> Result<Option<UpdateRelease>> {
        Ok(self.available.lock().clone())
    }
    async fn download_and_install(
        &self,
        _release: &UpdateRelease,
        on_progress: Arc<dyn Fn(UpdateProgress) + Send + Sync>,
    ) -> Result<()> {
        on_progress(UpdateProgress {
            downloaded: 100,
            total: 100,
            fraction: 1.0,
        });
        Ok(())
    }
    fn relaunch(&self) -> Result<()> {
        Ok(())
    }
}
