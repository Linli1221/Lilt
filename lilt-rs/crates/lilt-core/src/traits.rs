use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::watch;

use crate::error::Result;
use crate::models::{
    AlbumProfile, ArtistProfile, CategoryGroup, CategoryInfo, CategoryPlaylistsPage, CommentsPage,
    FmMode, HotSearchItem, Loudness, LyricFrameSnapshot, LyricPayload, Membership, MemoryStats,
    PlaybackSession, PlaybackSnapshot, Playlist, ProcessCpuStats, Profile, QrCodeChallenge,
    QrLoginKind, QrPollResult, RepeatMode, SearchResult, SearchSource, SearchType, SongShelf,
    SquareFeedPage, SquareTab, StreamInfo, Suggestions, Track, UpdateProgress, UpdateRelease, User,
};
use crate::settings::{LyricsMode, Settings, VolumeBalanceMode};
use crate::window_state::WindowState;

/// Async backend contract for QQ Music API (`lilt-qqmusic`).
#[async_trait]
pub trait MusicApi: Send + Sync {
    // --- Authentication ---
    async fn restore_session(&self) -> Result<Option<Profile>>;
    async fn start_qr_login(&self, kind: QrLoginKind) -> Result<QrCodeChallenge>;
    async fn poll_qr_login(&self, token: &str) -> Result<QrPollResult>;
    async fn logout(&self) -> Result<()>;
    async fn current_profile(&self) -> Option<Profile>;
    async fn user_membership(&self) -> Result<Membership>;

    // --- Home & Discovery ---
    async fn featured_playlists(&self, limit: usize) -> Result<Vec<Playlist>>;
    async fn charts(&self) -> Result<Vec<Playlist>>;
    async fn daily_recommend(&self) -> Result<Vec<Track>>;
    async fn recommended_playlists(&self) -> Result<Vec<Playlist>>;
    async fn recommended_song_shelves(&self) -> Result<Vec<SongShelf>>;
    async fn playlist_square_tabs(&self) -> Result<Vec<SquareTab>>;
    async fn playlist_all_tags(&self) -> Result<Vec<CategoryGroup>>;
    async fn playlist_square_feed(
        &self,
        from: usize,
        size: usize,
        include_head: bool,
    ) -> Result<SquareFeedPage>;
    async fn category_basic(&self, category_id: i64) -> Result<CategoryInfo>;
    async fn category_playlists(
        &self,
        category_id: i64,
        title_id: i64,
        page: usize,
        last_id: &str,
        size: usize,
        ai: bool,
    ) -> Result<CategoryPlaylistsPage>;
    async fn category_play_tracks(&self, category_id: i64, ai: bool) -> Result<Vec<Track>>;

    // --- Library & Catalog ---
    async fn user_playlists(&self, uid: i64) -> Result<(Vec<Playlist>, Vec<Playlist>)>;
    async fn liked_song_ids(&self, uid: i64) -> Result<Vec<i64>>;
    async fn like_song(&self, track_id: i64, like: bool) -> Result<()>;
    async fn liked_albums(&self, limit: usize, offset: usize) -> Result<(Vec<AlbumProfile>, bool)>;
    async fn like_album(&self, album_id: i64, like: bool) -> Result<()>;
    async fn playlist_detail(&self, id: i64) -> Result<Playlist>;
    async fn create_playlist(&self, name: &str) -> Result<Playlist>;
    async fn delete_playlist(&self, id: i64) -> Result<()>;
    async fn rename_playlist(&self, id: i64, name: &str) -> Result<()>;
    async fn add_to_playlist(&self, playlist_id: i64, track_ids: &[i64]) -> Result<()>;
    async fn remove_from_playlist(&self, playlist_id: i64, track_ids: &[i64]) -> Result<()>;
    async fn subscribe_playlist(&self, playlist_id: i64, subscribe: bool) -> Result<()>;
    async fn artist_detail(&self, id: i64) -> Result<ArtistProfile>;
    async fn album_detail(&self, id: i64) -> Result<AlbumProfile>;
    async fn user_detail(&self, id: i64) -> Result<User>;
    async fn purchased_songs(&self, limit: usize, offset: usize) -> Result<(Vec<Track>, bool)>;
    async fn purchased_albums(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<AlbumProfile>, bool)>;
    async fn personal_fm(&self, mode: FmMode) -> Result<Vec<Track>>;

    // --- Search & Comments ---
    async fn search_page(
        &self,
        query: &str,
        kind: SearchType,
        limit: usize,
        offset: usize,
        source: SearchSource,
    ) -> Result<SearchResult>;
    async fn hot_search(&self) -> Result<Vec<HotSearchItem>>;
    async fn search_suggest(&self, query: &str) -> Result<Suggestions>;
    async fn thread_comments(
        &self,
        thread_id: &str,
        offset: usize,
        limit: usize,
    ) -> Result<CommentsPage>;

    // --- Playback Assets ---
    async fn track_stream_url(&self, track: &Track, level: &str) -> Result<StreamInfo>;
    async fn track_lyrics(&self, track: &Track) -> Result<LyricPayload>;
    async fn track_loudness(&self, track: &Track) -> Result<Option<Loudness>>;
    async fn track_detail(&self, id: i64) -> Result<Track>;
}

/// Callback supplying additional tracks for Personal FM / Radio continuation.
pub type RadioFeedFn = Arc<dyn Fn() -> Vec<Track> + Send + Sync>;

/// Playback engine contract (`lilt-player`).
#[async_trait]
pub trait AudioEngine: Send + Sync {
    fn play_queue(&self, tracks: Vec<Track>, start_index: usize);
    fn play_track(&self, track: Track);
    fn enqueue_next(&self, track: Track);
    fn toggle_play(&self);
    fn pause(&self);
    fn resume(&self);
    fn next(&self);
    fn previous(&self);
    fn seek_ms(&self, position_ms: u64);
    fn set_volume(&self, volume: f64);
    fn set_shuffle(&self, shuffle: bool);
    fn set_repeat(&self, repeat: RepeatMode);
    fn set_quality(&self, quality: String);
    fn set_volume_balance(&self, mode: VolumeBalanceMode);
    fn set_playback_fade(&self, enabled: bool);
    fn attach_radio(&self, radio_id: String, feed: Option<RadioFeedFn>);
    fn snapshot(&self) -> PlaybackSnapshot;
    fn subscribe(&self) -> watch::Receiver<PlaybackSnapshot>;
    fn export_session(&self) -> Option<PlaybackSession>;
    fn restore_session(&self, session: PlaybackSession);
    fn active_cache_path(&self) -> Option<std::path::PathBuf>;
    fn cache_directory(&self) -> Option<std::path::PathBuf>;
    fn set_cache_limit_bytes(&self, limit_bytes: u64);
    async fn suspend_for_cache_move(&self) -> Result<()>;
    async fn resume_after_cache_move(&self, new_cache_dir: &Path) -> Result<()>;
    async fn shutdown(&self, fade: Duration) -> Result<()>;
}

/// Native Windows external lyrics overlay contract (`lilt-win-shell`).
pub trait LyricsOverlayBridge: Send + Sync {
    fn sync_settings(&self, settings: &Settings) -> Result<()>;
    fn update_lyrics(&self, snapshot: &LyricFrameSnapshot) -> Result<()>;
    fn set_desktop_locked(&self, locked: bool) -> Result<()>;
    fn set_cover_image(&self, bytes: Option<&[u8]>) -> Result<()>;
    fn set_dark_mode(&self, dark: bool) -> Result<()>;
    fn shutdown(&self);
}

/// Native Windows shell integration contract (`lilt-win-shell`).
pub trait WinShellBridge: Send + Sync {
    /// Acquires the single-instance mutex; returns `Ok(false)` if another instance was awakened.
    fn acquire_single_instance(&self, app_id: &str) -> Result<bool>;
    fn attach_main_window(&self, hwnd: isize) -> Result<()>;
    fn update_thumbnail_bar(&self, playing: bool, can_prev: bool, can_next: bool) -> Result<()>;
    fn init_tray(&self, tooltip: &str) -> Result<()>;
    fn update_tray_state(
        &self,
        playing: bool,
        lyrics_enabled: bool,
        lyrics_mode: LyricsMode,
    ) -> Result<()>;
    fn restore_window_bounds(&self, hwnd: isize, state: &WindowState) -> Result<()>;
    fn capture_window_bounds(&self, hwnd: isize, prev: Option<&WindowState>) -> Result<WindowState>;
    fn system_uses_dark_theme(&self) -> bool;
    fn process_memory_stats(&self) -> Result<MemoryStats>;
    fn process_cpu_stats(&self) -> Result<ProcessCpuStats>;
    fn shutdown(&self);
}

/// Ed25519-verified self-updater contract (`lilt-updater`).
#[async_trait]
pub trait UpdaterService: Send + Sync {
    fn enabled(&self) -> bool;
    async fn check(&self) -> Result<Option<UpdateRelease>>;
    async fn download_and_install(
        &self,
        release: &UpdateRelease,
        on_progress: Arc<dyn Fn(UpdateProgress) + Send + Sync>,
    ) -> Result<()>;
    fn relaunch(&self) -> Result<()>;
}
