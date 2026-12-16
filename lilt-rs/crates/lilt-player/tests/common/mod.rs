#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use lilt_audio::{
    AudioDevice, AudioDeviceFactory, AudioOutputConfig, DeviceFormat, DeviceSampleFormat,
    DeviceWriteStatus, Result as AudioResult,
};
use lilt_core::mocks::MockMusicApi;
use lilt_core::{
    AlbumProfile, ArtistProfile, CategoryGroup, CategoryInfo, CategoryPlaylistsPage, CommentsPage,
    FmMode, HotSearchItem, Loudness, LyricPayload, Membership, MusicApi, Playlist, Profile,
    QrCodeChallenge, QrLoginKind, QrPollResult, Result, SearchResult, SearchSource, SearchType,
    SongShelf, SquareFeedPage, SquareTab, StreamInfo, Suggestions, Track, User,
};
use tokio::sync::Notify;

pub struct NullAudioDevice {
    format: DeviceFormat,
    scratch: Vec<f32>,
    closed: bool,
}

impl AudioDevice for NullAudioDevice {
    fn format(&self) -> DeviceFormat {
        self.format
    }

    fn current_padding_frames(&self) -> u32 {
        0
    }

    fn write_frames_with(
        &mut self,
        _scratch_f32: &mut [f32],
        fill_f32: &mut dyn FnMut(&mut [f32]) -> usize,
    ) -> AudioResult<DeviceWriteStatus> {
        if self.closed {
            return Ok(DeviceWriteStatus::DeviceLost);
        }
        let len = (self.format.block_frames as usize) * 2;
        if self.scratch.len() < len {
            self.scratch.resize(len, 0.0);
        }
        let _written = fill_f32(&mut self.scratch[..len]);
        std::thread::sleep(Duration::from_millis(5));
        Ok(DeviceWriteStatus::Ok)
    }

    fn drain(&mut self, _timeout: Duration) -> AudioResult<()> {
        Ok(())
    }

    fn close(&mut self) {
        self.closed = true;
    }
}

pub struct NullAudioDeviceFactory {
    rate: u32,
}

impl NullAudioDeviceFactory {
    pub fn new(rate: u32) -> Self {
        Self { rate }
    }
}

impl AudioDeviceFactory for NullAudioDeviceFactory {
    fn open_device(
        &self,
        wanted_rate: u32,
        _config: &AudioOutputConfig,
    ) -> AudioResult<Box<dyn AudioDevice>> {
        let rate = wanted_rate.max(self.rate);
        let block_frames = (rate / 100).max(256);
        Ok(Box::new(NullAudioDevice {
            format: DeviceFormat {
                sample_rate: rate,
                channels: 2,
                bits_per_sample: 32,
                buffer_frames: block_frames * 4,
                block_frames,
                sample_format: DeviceSampleFormat::F32,
                exclusive: false,
            },
            scratch: vec![0.0; (block_frames as usize) * 2],
            closed: false,
        }))
    }
}

pub struct TestMusicApi {
    pub inner: MockMusicApi,
    pub stream_url: String,
    pub format: String,
    pub size: i64,
    pub loudness_gate: Option<Arc<Notify>>,
    pub loudness: Option<Loudness>,
}

impl TestMusicApi {
    pub fn new(stream_url: String, size: i64) -> Self {
        Self {
            inner: MockMusicApi::default(),
            stream_url,
            format: "mp3".into(),
            size,
            loudness_gate: None,
            loudness: None,
        }
    }
}

#[async_trait]
impl MusicApi for TestMusicApi {
    async fn restore_session(&self) -> Result<Option<Profile>> {
        self.inner.restore_session().await
    }
    async fn start_qr_login(&self, k: QrLoginKind) -> Result<QrCodeChallenge> {
        self.inner.start_qr_login(k).await
    }
    async fn poll_qr_login(&self, t: &str) -> Result<QrPollResult> {
        self.inner.poll_qr_login(t).await
    }
    async fn logout(&self) -> Result<()> {
        self.inner.logout().await
    }
    async fn current_profile(&self) -> Option<Profile> {
        self.inner.current_profile().await
    }
    async fn user_membership(&self) -> Result<Membership> {
        self.inner.user_membership().await
    }
    async fn featured_playlists(&self, l: usize) -> Result<Vec<Playlist>> {
        self.inner.featured_playlists(l).await
    }
    async fn charts(&self) -> Result<Vec<Playlist>> {
        self.inner.charts().await
    }
    async fn daily_recommend(&self) -> Result<Vec<Track>> {
        self.inner.daily_recommend().await
    }
    async fn recommended_playlists(&self) -> Result<Vec<Playlist>> {
        self.inner.recommended_playlists().await
    }
    async fn recommended_song_shelves(&self) -> Result<Vec<SongShelf>> {
        self.inner.recommended_song_shelves().await
    }
    async fn playlist_square_tabs(&self) -> Result<Vec<SquareTab>> {
        self.inner.playlist_square_tabs().await
    }
    async fn playlist_all_tags(&self) -> Result<Vec<CategoryGroup>> {
        self.inner.playlist_all_tags().await
    }
    async fn playlist_square_feed(
        &self,
        f: usize,
        s: usize,
        h: bool,
    ) -> Result<SquareFeedPage> {
        self.inner.playlist_square_feed(f, s, h).await
    }
    async fn category_basic(&self, id: i64) -> Result<CategoryInfo> {
        self.inner.category_basic(id).await
    }
    async fn category_playlists(
        &self,
        c: i64,
        t: i64,
        p: usize,
        l: &str,
        s: usize,
        a: bool,
    ) -> Result<CategoryPlaylistsPage> {
        self.inner.category_playlists(c, t, p, l, s, a).await
    }
    async fn category_play_tracks(&self, c: i64, a: bool) -> Result<Vec<Track>> {
        self.inner.category_play_tracks(c, a).await
    }
    async fn user_playlists(&self, u: i64) -> Result<(Vec<Playlist>, Vec<Playlist>)> {
        self.inner.user_playlists(u).await
    }
    async fn liked_song_ids(&self, u: i64) -> Result<Vec<i64>> {
        self.inner.liked_song_ids(u).await
    }
    async fn like_song(&self, t: i64, l: bool) -> Result<()> {
        self.inner.like_song(t, l).await
    }
    async fn liked_albums(&self, l: usize, o: usize) -> Result<(Vec<AlbumProfile>, bool)> {
        self.inner.liked_albums(l, o).await
    }
    async fn like_album(&self, a: i64, l: bool) -> Result<()> {
        self.inner.like_album(a, l).await
    }
    async fn playlist_detail(&self, id: i64) -> Result<Playlist> {
        self.inner.playlist_detail(id).await
    }
    async fn create_playlist(&self, n: &str) -> Result<Playlist> {
        self.inner.create_playlist(n).await
    }
    async fn delete_playlist(&self, id: i64) -> Result<()> {
        self.inner.delete_playlist(id).await
    }
    async fn rename_playlist(&self, id: i64, n: &str) -> Result<()> {
        self.inner.rename_playlist(id, n).await
    }
    async fn add_to_playlist(&self, p: i64, t: &[i64]) -> Result<()> {
        self.inner.add_to_playlist(p, t).await
    }
    async fn remove_from_playlist(&self, p: i64, t: &[i64]) -> Result<()> {
        self.inner.remove_from_playlist(p, t).await
    }
    async fn subscribe_playlist(&self, p: i64, s: bool) -> Result<()> {
        self.inner.subscribe_playlist(p, s).await
    }
    async fn artist_detail(&self, id: i64) -> Result<ArtistProfile> {
        self.inner.artist_detail(id).await
    }
    async fn album_detail(&self, id: i64) -> Result<AlbumProfile> {
        self.inner.album_detail(id).await
    }
    async fn user_detail(&self, id: i64) -> Result<User> {
        self.inner.user_detail(id).await
    }
    async fn purchased_songs(&self, l: usize, o: usize) -> Result<(Vec<Track>, bool)> {
        self.inner.purchased_songs(l, o).await
    }
    async fn purchased_albums(&self, l: usize, o: usize) -> Result<(Vec<AlbumProfile>, bool)> {
        self.inner.purchased_albums(l, o).await
    }
    async fn personal_fm(&self, m: FmMode) -> Result<Vec<Track>> {
        self.inner.personal_fm(m).await
    }
    async fn search_page(
        &self,
        q: &str,
        k: SearchType,
        l: usize,
        o: usize,
        s: SearchSource,
    ) -> Result<SearchResult> {
        self.inner.search_page(q, k, l, o, s).await
    }
    async fn hot_search(&self) -> Result<Vec<HotSearchItem>> {
        self.inner.hot_search().await
    }
    async fn search_suggest(&self, q: &str) -> Result<Suggestions> {
        self.inner.search_suggest(q).await
    }
    async fn thread_comments(&self, id: &str, o: usize, l: usize) -> Result<CommentsPage> {
        self.inner.thread_comments(id, o, l).await
    }
    async fn track_stream_url(&self, _track: &Track, level: &str) -> Result<StreamInfo> {
        Ok(StreamInfo {
            url: self.stream_url.clone(),
            size: self.size,
            format: self.format.clone(),
            level: level.to_string(),
            gain: 0.0,
            peak: 0.0,
        })
    }
    async fn track_lyrics(&self, t: &Track) -> Result<LyricPayload> {
        self.inner.track_lyrics(t).await
    }
    async fn track_loudness(&self, _track: &Track) -> Result<Option<Loudness>> {
        if let Some(gate) = &self.loudness_gate {
            gate.notified().await;
        }
        Ok(self.loudness)
    }
    async fn track_detail(&self, id: i64) -> Result<Track> {
        self.inner.track_detail(id).await
    }
}
