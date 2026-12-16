//! High-level audio playback state machine, queue/shuffle/repeat/radio management,
//! streaming cache coordination, loudness normalization, SMTC media keys, and
//! safe Windows cache-move suspension.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use lilt_audio::{AudioOutput, AudioOutputConfig, SymphoniaDecoder, DEFAULT_FADE_DURATION};
use lilt_core::{
    AudioEngine, LiltError, Loudness, MediaCommand, MusicApi, PlaybackSession, PlaybackSnapshot,
    RadioFeedFn, RepeatMode, Result, Settings, StreamInfo, Track, VolumeBalanceMode,
    SPECTRUM_BANDS,
};
use parking_lot::{Mutex, RwLock};
use reqwest::Client;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tracing::warn;

use crate::cache::Cache;
use crate::download::{build_streaming_http_client, Download, DownloadMediaSource};
use crate::loudness::{effective_gain, with_loudness};
use crate::smtc::{SmtcController, SmtcMetadata, SmtcPlaybackState};

const LATE_LOUDNESS_WAIT: Duration = Duration::from_millis(50);
const LATE_LOUDNESS_RAMP: Duration = Duration::from_millis(200);
const VOLUME_RAMP: Duration = Duration::from_millis(50);
const SEEK_FADE_GAP: Duration = Duration::from_millis(30);
const SNAPSHOT_POLL_INTERVAL: Duration = Duration::from_millis(50);
const SMTC_TIMELINE_INTERVAL: Duration = Duration::from_millis(1000);
const PREVIOUS_RESTART_THRESHOLD_MS: u64 = 3000;
const DOWNLOAD_RELEASE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
struct SuspendedState {
    at: usize,
    position_ms: u64,
    was_playing: bool,
}

struct QueueState {
    queue: Vec<Track>,
    order: Vec<usize>,
    at: Option<usize>,
    current: Option<Track>,
    stream: Option<StreamInfo>,
    playing: bool,
    loading: bool,
    seeking: bool,
    position_ms: u64,
    duration_ms: u64,
    volume: f64,
    shuffle: bool,
    repeat: RepeatMode,
    quality: String,
    volume_balance: VolumeBalanceMode,
    playback_fade: bool,
    radio: String,
    radio_feed: Option<RadioFeedFn>,
    radio_fetching: bool,
    error: Option<String>,
    queue_version: u64,
    suspended: Option<SuspendedState>,
}

impl QueueState {
    fn fade_duration(&self) -> Option<Duration> {
        if self.playback_fade {
            Some(DEFAULT_FADE_DURATION)
        } else {
            None
        }
    }

    fn effective_gain(&self) -> f32 {
        effective_gain(self.volume, self.stream.as_ref(), self.volume_balance)
    }
}

/// Complete playback controller implementing `lilt_core::AudioEngine`.
pub struct LiltPlayer {
    rt: Handle,
    api: Arc<dyn MusicApi>,
    http: Client,
    audio: Arc<AudioOutput>,
    cache: RwLock<Option<Arc<Cache>>>,
    cache_limit_bytes: AtomicU64,
    state: Mutex<QueueState>,
    active_download: Mutex<Option<Arc<Download>>>,
    snapshot_tx: watch::Sender<PlaybackSnapshot>,
    smtc: Arc<SmtcController>,
    self_weak: Mutex<Option<Weak<Self>>>,
    open_gen: AtomicU64,
    seek_gen: AtomicU64,
    shut_down: AtomicBool,
    poll_stop: Arc<AtomicBool>,
    poll_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl LiltPlayer {
    /// Creates a new playback engine backed by `api`, optional `cache`, initial `settings`, and `AudioOutput`.
    ///
    /// Must be constructed inside a Tokio runtime context.
    pub fn new(
        api: Arc<dyn MusicApi>,
        cache: Option<Arc<Cache>>,
        settings: &Settings,
        audio: AudioOutput,
    ) -> Arc<Self> {
        Self::with_runtime(Handle::current(), api, cache, settings, audio)
    }

    /// Creates a new playback engine using an explicit Tokio runtime `Handle`.
    pub fn with_runtime(
        rt: Handle,
        api: Arc<dyn MusicApi>,
        cache: Option<Arc<Cache>>,
        settings: &Settings,
        audio: AudioOutput,
    ) -> Arc<Self> {
        let default_limit = (settings.cache_mb.max(0) as u64).saturating_mul(1024 * 1024);
        let initial_cache_limit = cache
            .as_ref()
            .map_or(default_limit, |c| c.current_limit());
        let initial_volume = settings.volume.clamp(0.0, 1.0);
        let initial_quality = if settings.quality.is_empty() {
            "lossless".to_string()
        } else {
            settings.quality.clone()
        };
        let initial_balance = settings.effective_volume_balance();

        let initial_snapshot = PlaybackSnapshot {
            volume: initial_volume,
            shuffle: false,
            repeat: RepeatMode::Off,
            ..PlaybackSnapshot::default()
        };
        let (snapshot_tx, _rx) = watch::channel(initial_snapshot);

        let queue_state = QueueState {
            queue: Vec::new(),
            order: Vec::new(),
            at: None,
            current: None,
            stream: None,
            playing: false,
            loading: false,
            seeking: false,
            position_ms: 0,
            duration_ms: 0,
            volume: initial_volume,
            shuffle: false,
            repeat: RepeatMode::Off,
            quality: initial_quality,
            volume_balance: initial_balance,
            playback_fade: settings.playback_fade,
            radio: String::new(),
            radio_feed: None,
            radio_fetching: false,
            error: None,
            queue_version: 0,
            suspended: None,
        };

        let weak_slot: Arc<Mutex<Option<Weak<Self>>>> = Arc::new(Mutex::new(None));
        let cmd_slot = Arc::clone(&weak_slot);
        let smtc = Arc::new(SmtcController::new(Arc::new(move |cmd| {
            if let Some(player) = cmd_slot.lock().as_ref().and_then(Weak::upgrade) {
                player.handle_media_command(cmd);
            }
        })));

        let poll_stop = Arc::new(AtomicBool::new(false));
        let player = Arc::new(Self {
            rt,
            api,
            http: build_streaming_http_client(),
            audio: Arc::new(audio),
            cache: RwLock::new(cache),
            cache_limit_bytes: AtomicU64::new(initial_cache_limit),
            state: Mutex::new(queue_state),
            active_download: Mutex::new(None),
            snapshot_tx,
            smtc,
            self_weak: Mutex::new(None),
            open_gen: AtomicU64::new(1),
            seek_gen: AtomicU64::new(1),
            shut_down: AtomicBool::new(false),
            poll_stop: Arc::clone(&poll_stop),
            poll_thread: Mutex::new(None),
        });

        let weak = Arc::downgrade(&player);
        *weak_slot.lock() = Some(weak.clone());
        *player.self_weak.lock() = Some(weak);

        let end_weak = Arc::downgrade(&player);
        player.audio.set_on_end(Some(Arc::new(move || {
            if let Some(p) = end_weak.upgrade() {
                p.on_track_end();
            }
        })));

        let poll_weak = Arc::downgrade(&player);
        let poll_handle = std::thread::Builder::new()
            .name("lilt-player-poll".into())
            .spawn(move || Self::poll_loop(poll_weak, poll_stop))
            .ok();
        *player.poll_thread.lock() = poll_handle;

        player
    }

    /// Creates a player configured with default `AudioOutputConfig::default()`.
    pub fn with_default_audio(
        rt: Handle,
        api: Arc<dyn MusicApi>,
        cache: Option<Arc<Cache>>,
        settings: &Settings,
    ) -> Arc<Self> {
        let audio = AudioOutput::new(AudioOutputConfig::default());
        Self::with_runtime(rt, api, cache, settings, audio)
    }

    /// Attaches an application `HWND` (passed as `isize`) to Windows SMTC media controls.
    pub fn attach_window(&self, hwnd: isize) {
        self.smtc.attach_window(hwnd);
    }

    /// Handles an incoming OS media key or seek bar command from SMTC or global shortcuts.
    pub fn handle_media_command(&self, cmd: MediaCommand) {
        match cmd {
            MediaCommand::Play => self.resume(),
            MediaCommand::Pause => self.pause(),
            MediaCommand::TogglePlay => self.toggle_play(),
            MediaCommand::Next => self.next(),
            MediaCommand::Previous => self.previous(),
            MediaCommand::SeekMs(ms) => self.seek_ms(ms),
        }
    }

    /// Returns a reference to the underlying `Cache`, if configured.
    pub fn cache(&self) -> Option<Arc<Cache>> {
        self.cache.read().clone()
    }

    /// Updates or clears the cache instance without interrupting playback.
    pub fn set_cache(&self, cache: Option<Arc<Cache>>) {
        if let Some(ref c) = cache {
            self.cache_limit_bytes
                .store(c.current_limit(), Ordering::Release);
        }
        *self.cache.write() = cache;
    }

    /// Synchronously builds a snapshot of current playback state.
    pub fn current_snapshot(&self) -> PlaybackSnapshot {
        self.build_snapshot()
    }

    /// Removes the track at `order_pos` from the queue, adjusting `at` smoothly.
    pub fn remove_at(&self, order_pos: usize) {
        let mut emptied = false;
        let reopen_at = {
            let mut s = self.state.lock();
            if order_pos >= s.order.len() {
                return;
            }
            let removed_queue_idx = s.order.remove(order_pos);
            s.queue.remove(removed_queue_idx);
            for idx in &mut s.order {
                if *idx > removed_queue_idx {
                    *idx -= 1;
                }
            }
            s.queue_version = s.queue_version.wrapping_add(1);

            if s.order.is_empty() {
                s.at = None;
                s.current = None;
                s.stream = None;
                s.playing = false;
                s.loading = false;
                s.seeking = false;
                s.position_ms = 0;
                s.duration_ms = 0;
                s.error = None;
                s.suspended = None;
                emptied = true;
                None
            } else {
                match s.at {
                    Some(cur) if order_pos < cur => {
                        s.at = Some(cur - 1);
                        None
                    }
                    Some(cur) if order_pos == cur => {
                        let next_pos = cur.min(s.order.len() - 1);
                        s.at = Some(next_pos);
                        let play = s.playing;
                        Some((next_pos, play))
                    }
                    _ => None,
                }
            }
        };

        if let Some((pos, play)) = reopen_at {
            self.spawn_open(pos, 0, play);
        } else if emptied {
            self.stop_active_audio_and_download();
            self.smtc.clear();
        }
        self.publish_snapshot();
    }

    /// Empties the playback queue and stops playback.
    pub fn clear_queue(&self) {
        self.play_queue(Vec::new(), 0);
    }

    fn arc_self(&self) -> Option<Arc<Self>> {
        self.self_weak.lock().as_ref().and_then(Weak::upgrade)
    }

    fn poll_loop(weak: Weak<Self>, stop: Arc<AtomicBool>) {
        let mut last_smtc_update = std::time::Instant::now();
        let mut last_smtc_pos = u64::MAX;
        while !stop.load(Ordering::Acquire) {
            std::thread::sleep(SNAPSHOT_POLL_INTERVAL);
            if stop.load(Ordering::Acquire) {
                break;
            }
            let Some(player) = weak.upgrade() else {
                break;
            };
            let snap = player.build_snapshot();
            let _ = player.snapshot_tx.send(snap.clone());

            if snap.playing
                && snap.duration_ms > 0
                && (last_smtc_update.elapsed() >= SMTC_TIMELINE_INTERVAL
                    || snap.position_ms.abs_diff(last_smtc_pos) > 1500)
            {
                player
                    .smtc
                    .set_timeline(snap.position_ms, snap.duration_ms);
                last_smtc_pos = snap.position_ms;
                last_smtc_update = std::time::Instant::now();
            }
        }
    }

    fn build_snapshot(&self) -> PlaybackSnapshot {
        let mut s = self.state.lock();
        let audio_pos = self.audio.position_ms();
        if !s.loading && !s.seeking && s.suspended.is_none() && (s.playing || audio_pos > 0) {
            s.position_ms = audio_pos;
        }
        let dl_progress = self
            .active_download
            .lock()
            .as_ref()
            .map_or(0.0, |d| d.progress());

        let (spectrum, bass_energy) = if s.playing && !s.loading && s.suspended.is_none() {
            let (bands, bass, _) = self.audio.levels();
            (bands, bass)
        } else {
            ([0.0; SPECTRUM_BANDS], 0.0)
        };

        PlaybackSnapshot {
            current: s.current.clone(),
            stream: s.stream.clone(),
            queue: s.queue.clone(),
            order: s.order.clone(),
            at: s.at,
            playing: s.playing,
            loading: s.loading,
            seeking: s.seeking,
            position_ms: s.position_ms,
            duration_ms: s.duration_ms,
            download_progress: dl_progress,
            volume: s.volume,
            shuffle: s.shuffle,
            repeat: s.repeat,
            radio: s.radio.clone(),
            spectrum,
            bass_energy,
            error: s.error.clone(),
            queue_version: s.queue_version,
        }
    }

    fn publish_snapshot(&self) {
        let snap = self.build_snapshot();
        let _ = self.snapshot_tx.send(snap);
    }

    fn stop_active_audio_and_download(&self) {
        self.open_gen.fetch_add(1, Ordering::AcqRel);
        self.seek_gen.fetch_add(1, Ordering::AcqRel);
        self.audio.stop_track();
        let dl = self.active_download.lock().take();
        if let Some(dl) = dl {
            dl.close();
            let _ = dl.wait_released(DOWNLOAD_RELEASE_TIMEOUT);
        }
    }

    fn spawn_open(&self, at: usize, start_ms: u64, play: bool) {
        let Some(player) = self.arc_self() else {
            return;
        };
        if self.shut_down.load(Ordering::Acquire) {
            return;
        }
        let gen = self.open_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.seek_gen.fetch_add(1, Ordering::AcqRel);

        let track = {
            let mut s = self.state.lock();
            if at >= s.order.len() {
                return;
            }
            let idx = s.order[at];
            let Some(track) = s.queue.get(idx).cloned() else {
                return;
            };
            s.at = Some(at);
            s.current = Some(track.clone());
            s.stream = None;
            s.loading = true;
            s.seeking = false;
            s.playing = play;
            s.position_ms = start_ms;
            s.duration_ms = track.duration_ms.max(0) as u64;
            s.error = None;
            s.suspended = None;
            track
        };

        self.smtc.set_playback_state(if play {
            SmtcPlaybackState::Playing
        } else {
            SmtcPlaybackState::Paused
        });
        self.smtc.set_metadata(SmtcMetadata {
            title: track.name.clone(),
            artist: track.artist_names(),
            album: track.album.name.clone(),
            cover_bytes: self
                .cache()
                .and_then(|c| c.lookup_cover(&track.album.pic_url)),
        });
        self.smtc
            .set_timeline(start_ms, track.duration_ms.max(0) as u64);
        self.publish_snapshot();

        self.rt.spawn(async move {
            player.open_track_async(gen, at, track, play).await;
        });
    }

    async fn open_track_async(
        self: Arc<Self>,
        gen: u64,
        at: usize,
        track: Track,
        play: bool,
    ) {
        if self.is_open_stale(gen) {
            return;
        }

        // Release previous track's decoder & download handles cleanly before opening next track.
        {
            let prev_dl = self.active_download.lock().take();
            let audio = Arc::clone(&self.audio);
            let _ = tokio::task::spawn_blocking(move || {
                audio.stop_track();
                if let Some(dl) = prev_dl {
                    dl.close();
                    dl.wait_released(DOWNLOAD_RELEASE_TIMEOUT);
                }
            })
            .await;
        }

        if self.is_open_stale(gen) {
            return;
        }

        let quality = self.state.lock().quality.clone();
        let cache = self.cache();

        if !track.album.pic_url.is_empty() {
            let cover_player = Arc::clone(&self);
            let cover_track = track.clone();
            self.rt.spawn(async move {
                cover_player.fetch_and_apply_cover(gen, cover_track).await;
            });
        }

        let (dl, mut stream_info, is_cached) = if let Some((cached_dl, cached_st)) =
            cache.as_ref().and_then(|c| c.lookup(track.id, &quality))
        {
            (cached_dl, cached_st, true)
        } else {
            let st = match self.api.track_stream_url(&track, &quality).await {
                Ok(st) => st,
                Err(err) => {
                    if !self.is_open_stale(gen) {
                        let mut s = self.state.lock();
                        s.loading = false;
                        s.playing = false;
                        s.error = Some(err.to_string());
                        drop(s);
                        self.smtc.set_playback_state(SmtcPlaybackState::Stopped);
                        self.publish_snapshot();
                    }
                    return;
                }
            };
            if self.is_open_stale(gen) {
                return;
            }
            if st.url.is_empty() {
                let mut s = self.state.lock();
                s.loading = false;
                s.playing = false;
                s.error = Some("empty stream URL".into());
                drop(s);
                self.smtc.set_playback_state(SmtcPlaybackState::Stopped);
                self.publish_snapshot();
                return;
            }

            let dl = if let Some(c) = cache.as_ref() {
                c.download_stream(&self.rt, self.http.clone(), track.id, &st)
            } else {
                let temp = crate::download::temporary_download_file().ok();
                Download::start_http(
                    &self.rt,
                    self.http.clone(),
                    st.url.clone(),
                    st.size.max(0) as u64,
                    temp,
                    None,
                )
            };
            (dl, st, false)
        };

        if self.is_open_stale(gen) {
            dl.close();
            let _ = tokio::task::spawn_blocking(move || dl.wait_released(DOWNLOAD_RELEASE_TIMEOUT))
                .await;
            return;
        }

        // Embedded loudness fallback + async late-loudness lookup (50ms window, 200ms smooth ramp).
        if stream_info.gain == 0.0 && stream_info.peak == 0.0 {
            if let Some(vol) = track.volume {
                stream_info = with_loudness(&stream_info, vol.gain, vol.peak);
            }
        }

        if stream_info.gain == 0.0 && stream_info.peak == 0.0 {
            let (ltx, lrx) = tokio::sync::oneshot::channel();
            let api = Arc::clone(&self.api);
            let ltrack = track.clone();
            let lplayer = Arc::clone(&self);
            self.rt.spawn(async move {
                let res = api.track_loudness(&ltrack).await.ok().flatten();
                if ltx.send(res).is_err() {
                    if let Some(loudness) = res {
                        lplayer.apply_late_loudness(gen, loudness);
                    }
                }
            });

            if let Ok(Ok(Some(loudness))) = tokio::time::timeout(LATE_LOUDNESS_WAIT, lrx).await {
                stream_info = with_loudness(&stream_info, loudness.gain, loudness.peak);
            }
        }

        if self.is_open_stale(gen) {
            dl.close();
            let _ = tokio::task::spawn_blocking(move || dl.wait_released(DOWNLOAD_RELEASE_TIMEOUT))
                .await;
            return;
        }

        *self.active_download.lock() = Some(Arc::clone(&dl));

        let seek_gate = Arc::new(AtomicBool::new(is_cached));
        let ext_hint = if stream_info.format.is_empty() {
            None
        } else {
            Some(stream_info.format.clone())
        };
        let dur_hint = if track.duration_ms > 0 {
            Some(track.duration_ms as u64)
        } else {
            None
        };
        let dl_for_probe = Arc::clone(&dl);
        let gate_for_probe = Arc::clone(&seek_gate);
        let decode_res = tokio::task::spawn_blocking(move || {
            let source = DownloadMediaSource::new(dl_for_probe, gate_for_probe);
            SymphoniaDecoder::open(
                Box::new(source),
                ext_hint.as_deref(),
                dur_hint,
                Some(seek_gate),
            )
        })
        .await;

        let decoder = match decode_res {
            Ok(Ok(dec)) => dec,
            Ok(Err(err)) => {
                dl.close();
                if !self.is_open_stale(gen) {
                    warn!("audio probe failed for track {} (at {}): {err}", track.id, at);
                    *self.active_download.lock() = None;
                    let mut s = self.state.lock();
                    s.loading = false;
                    s.playing = false;
                    s.error = Some(err.to_string());
                    drop(s);
                    self.smtc.set_playback_state(SmtcPlaybackState::Stopped);
                    self.publish_snapshot();
                }
                return;
            }
            Err(err) => {
                dl.close();
                if !self.is_open_stale(gen) {
                    *self.active_download.lock() = None;
                    let mut s = self.state.lock();
                    s.loading = false;
                    s.playing = false;
                    s.error = Some(err.to_string());
                    drop(s);
                    self.publish_snapshot();
                }
                return;
            }
        };

        if self.is_open_stale(gen) {
            drop(decoder);
            dl.close();
            *self.active_download.lock() = None;
            return;
        }

        let dec_info = decoder.info();
        let actual_dur_ms = dec_info
            .total_frames
            .map(|f| f.saturating_mul(1000) / u64::from(dec_info.sample_rate.max(1)))
            .unwrap_or_else(|| track.duration_ms.max(0) as u64);

        let (effective_start_ms, gain, fade_in, should_play) = {
            let mut s = self.state.lock();
            if s.at != Some(at) || self.is_open_stale(gen) {
                drop(s);
                drop(decoder);
                dl.close();
                return;
            }
            s.stream = Some(stream_info.clone());
            s.duration_ms = actual_dur_ms;
            let effective_start_ms = s.position_ms;
            let should_play = s.playing && play;
            let fade_in = if should_play { s.fade_duration() } else { None };
            (effective_start_ms, s.effective_gain(), fade_in, should_play)
        };
        let start_frame = effective_start_ms.saturating_mul(dec_info.sample_rate as u64) / 1000;

        let audio = Arc::clone(&self.audio);
        let start_res = tokio::task::spawn_blocking(move || {
            audio.start_track(decoder, start_frame, should_play, gain, fade_in)
        })
        .await;

        let start_err = match start_res {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e.to_string()),
            Err(e) => Some(e.to_string()),
        };
        if let Some(msg) = start_err {
            if !self.is_open_stale(gen) {
                let mut s = self.state.lock();
                s.loading = false;
                s.playing = false;
                s.error = Some(msg);
                drop(s);
                self.smtc.set_playback_state(SmtcPlaybackState::Stopped);
                self.publish_snapshot();
            }
            return;
        }

        let (final_ms, deferred_seek, final_play) = {
            let mut s = self.state.lock();
            if s.at != Some(at) || self.is_open_stale(gen) {
                return;
            }
            s.loading = false;
            let cur_pos = s.position_ms;
            let cur_play = s.playing && play;
            let deferred = (cur_pos != effective_start_ms).then_some((cur_pos, cur_play));
            (cur_pos, deferred, cur_play)
        };
        if let Some((pos, resume)) = deferred_seek {
            let _ = self.audio.seek_ms(pos, resume, None);
        }

        self.smtc.set_timeline(final_ms, actual_dur_ms);
        self.smtc.set_playback_state(if final_play {
            SmtcPlaybackState::Playing
        } else {
            SmtcPlaybackState::Paused
        });
        self.publish_snapshot();
    }

    async fn fetch_and_apply_cover(self: Arc<Self>, gen: u64, track: Track) {
        let url = &track.album.pic_url;
        if url.is_empty() || self.is_open_stale(gen) {
            return;
        }
        let cache = self.cache();
        if let Some(bytes) = cache.as_ref().and_then(|c| c.lookup_cover(url)) {
            if !self.is_open_stale(gen) {
                self.smtc.set_metadata(SmtcMetadata {
                    title: track.name.clone(),
                    artist: track.artist_names(),
                    album: track.album.name.clone(),
                    cover_bytes: Some(bytes),
                });
            }
            return;
        }

        let Ok(resp) = self.http.get(url).send().await else {
            return;
        };
        if !resp.status().is_success() || self.is_open_stale(gen) {
            return;
        }
        let Ok(bytes) = resp.bytes().await else {
            return;
        };
        if bytes.is_empty() || self.is_open_stale(gen) {
            return;
        }
        let vec = bytes.to_vec();
        if let Some(c) = cache.as_ref() {
            c.keep_cover(url, &vec);
        }
        if !self.is_open_stale(gen) {
            self.smtc.set_metadata(SmtcMetadata {
                title: track.name.clone(),
                artist: track.artist_names(),
                album: track.album.name.clone(),
                cover_bytes: Some(vec),
            });
        }
    }

    fn apply_late_loudness(&self, gen: u64, loudness: Loudness) {
        if self.is_open_stale(gen) {
            return;
        }
        let new_gain = {
            let mut s = self.state.lock();
            if self.is_open_stale(gen) {
                return;
            }
            let Some(st) = s.stream.as_ref() else {
                return;
            };
            s.stream = Some(with_loudness(st, loudness.gain, loudness.peak));
            s.effective_gain()
        };
        let _ = self.audio.set_gain(new_gain, LATE_LOUDNESS_RAMP);
        self.publish_snapshot();
    }

    fn is_open_stale(&self, gen: u64) -> bool {
        self.shut_down.load(Ordering::Acquire) || self.open_gen.load(Ordering::Acquire) != gen
    }

    fn on_track_end(&self) {
        if self.shut_down.load(Ordering::Acquire) {
            return;
        }
        let next_action = {
            let mut s = self.state.lock();
            if s.loading || s.suspended.is_some() {
                return;
            }
            if s.repeat == RepeatMode::One {
                s.at.map(|pos| (pos, false))
            } else if let Some(next_pos) = next_index_in(&s.order, s.at, s.repeat, false) {
                Some((next_pos, false))
            } else if s.radio_feed.is_some() {
                Some((0, true))
            } else {
                s.playing = false;
                s.position_ms = 0;
                None
            }
        };

        match next_action {
            Some((pos, false)) => self.spawn_open(pos, 0, true),
            Some((_, true)) => self.trigger_radio_continuation(),
            None => {
                self.smtc.set_playback_state(SmtcPlaybackState::Stopped);
                self.publish_snapshot();
            }
        }
    }

    fn trigger_radio_continuation(&self) {
        let Some(player) = self.arc_self() else {
            return;
        };
        let feed = {
            let mut s = self.state.lock();
            if s.radio_fetching {
                return;
            }
            let Some(feed) = s.radio_feed.clone() else {
                s.playing = false;
                return;
            };
            s.radio_fetching = true;
            feed
        };
        self.publish_snapshot();

        self.rt.spawn(async move {
            let tracks = tokio::task::spawn_blocking(move || feed())
                .await
                .unwrap_or_default();
            let start_pos = {
                let mut s = player.state.lock();
                s.radio_fetching = false;
                if tracks.is_empty() {
                    s.playing = false;
                    None
                } else {
                    let existing: HashSet<i64> = s.queue.iter().map(|t| t.id).collect();
                    let mut to_add: Vec<Track> = tracks
                        .iter()
                        .filter(|t| !existing.contains(&t.id))
                        .cloned()
                        .collect();
                    if to_add.is_empty() {
                        to_add = tracks;
                    }
                    let old_len = s.queue.len();
                    let new_start_order_pos = s.order.len();
                    s.queue.extend(to_add);
                    let added_count = s.queue.len() - old_len;
                    let mut new_indices: Vec<usize> = (old_len..old_len + added_count).collect();
                    if s.shuffle && new_indices.len() > 1 {
                        shuffle_slice(&mut new_indices);
                    }
                    s.order.extend(new_indices);
                    s.queue_version = s.queue_version.wrapping_add(1);
                    Some(new_start_order_pos)
                }
            };

            if let Some(pos) = start_pos {
                player.spawn_open(pos, 0, true);
            } else {
                player.smtc.set_playback_state(SmtcPlaybackState::Stopped);
                player.publish_snapshot();
            }
        });
    }

    fn refresh_gain(&self) {
        let gain = self.state.lock().effective_gain();
        let _ = self.audio.set_gain(gain, VOLUME_RAMP);
    }
}

impl Drop for LiltPlayer {
    fn drop(&mut self) {
        self.poll_stop.store(true, Ordering::Release);
        if let Some(handle) = self.poll_thread.lock().take() {
            let _ = handle.join();
        }
    }
}

#[async_trait]
impl AudioEngine for LiltPlayer {
    fn play_queue(&self, tracks: Vec<Track>, start_index: usize) {
        if self.shut_down.load(Ordering::Acquire) {
            return;
        }
        if tracks.is_empty() {
            {
                let mut s = self.state.lock();
                s.queue.clear();
                s.order.clear();
                s.at = None;
                s.current = None;
                s.stream = None;
                s.playing = false;
                s.loading = false;
                s.seeking = false;
                s.position_ms = 0;
                s.duration_ms = 0;
                s.radio.clear();
                s.radio_feed = None;
                s.error = None;
                s.suspended = None;
                s.queue_version = s.queue_version.wrapping_add(1);
            }
            self.stop_active_audio_and_download();
            self.smtc.clear();
            self.publish_snapshot();
            return;
        }

        let start = start_index.min(tracks.len() - 1);
        let open_at = {
            let mut s = self.state.lock();
            s.order = build_order(tracks.len(), Some(start), s.shuffle);
            let open_at = if s.shuffle { 0 } else { start };
            s.queue = tracks;
            s.radio.clear();
            s.radio_feed = None;
            s.queue_version = s.queue_version.wrapping_add(1);
            open_at
        };
        self.spawn_open(open_at, 0, true);
    }

    fn play_track(&self, track: Track) {
        self.play_queue(vec![track], 0);
    }

    fn enqueue_next(&self, track: Track) {
        if self.shut_down.load(Ordering::Acquire) {
            return;
        }
        let was_empty = {
            let mut s = self.state.lock();
            if s.queue.is_empty() {
                true
            } else {
                let new_idx = s.queue.len();
                s.queue.push(track.clone());
                let insert_pos = s.at.map_or(0, |a| (a + 1).min(s.order.len()));
                s.order.insert(insert_pos, new_idx);
                s.queue_version = s.queue_version.wrapping_add(1);
                false
            }
        };
        if was_empty {
            self.play_track(track);
        } else {
            self.publish_snapshot();
        }
    }

    fn toggle_play(&self) {
        if self.shut_down.load(Ordering::Acquire) {
            return;
        }
        let (playing, has_current, fallback_at) = {
            let s = self.state.lock();
            (
                s.playing,
                s.current.is_some(),
                if !s.order.is_empty() {
                    Some(s.at.unwrap_or(0))
                } else {
                    None
                },
            )
        };
        if playing {
            self.pause();
        } else if has_current {
            self.resume();
        } else if let Some(at) = fallback_at {
            self.spawn_open(at, 0, true);
        }
    }

    fn pause(&self) {
        self.seek_gen.fetch_add(1, Ordering::AcqRel);
        let fade = {
            let mut s = self.state.lock();
            if !s.playing && !s.seeking {
                return;
            }
            s.playing = false;
            s.seeking = false;
            if s.suspended.is_some() {
                if let Some(ref mut susp) = s.suspended {
                    susp.was_playing = false;
                }
                return;
            }
            s.fade_duration()
        };
        let _ = self.audio.pause(fade);
        self.smtc.set_playback_state(SmtcPlaybackState::Paused);
        self.publish_snapshot();
    }

    fn resume(&self) {
        if self.shut_down.load(Ordering::Acquire) {
            return;
        }
        let (fade, need_open) = {
            let mut s = self.state.lock();
            if s.suspended.is_some() {
                if let Some(ref mut susp) = s.suspended {
                    susp.was_playing = true;
                }
                s.playing = true;
                return;
            }
            let Some(at) = s.at else {
                return;
            };
            s.playing = true;
            if s.stream.is_none() && !s.loading {
                (None, Some((at, s.position_ms)))
            } else {
                (s.fade_duration(), None)
            }
        };

        if let Some((at, pos_ms)) = need_open {
            self.spawn_open(at, pos_ms, true);
            return;
        }

        let _ = self.audio.play(fade);
        self.smtc.set_playback_state(SmtcPlaybackState::Playing);
        self.publish_snapshot();
    }

    fn next(&self) {
        if self.shut_down.load(Ordering::Acquire) {
            return;
        }
        let (next_pos, use_radio) = {
            let s = self.state.lock();
            if s.order.is_empty() {
                return;
            }
            if let Some(pos) = next_index_in(&s.order, s.at, s.repeat, true) {
                (Some(pos), false)
            } else if s.radio_feed.is_some() {
                (None, true)
            } else {
                (None, false)
            }
        };
        if let Some(pos) = next_pos {
            self.spawn_open(pos, 0, true);
        } else if use_radio {
            self.trigger_radio_continuation();
        }
    }

    fn previous(&self) {
        if self.shut_down.load(Ordering::Acquire) {
            return;
        }
        let pos_ms = self.audio.position_ms().max(self.state.lock().position_ms);
        if pos_ms > PREVIOUS_RESTART_THRESHOLD_MS {
            self.seek_ms(0);
            return;
        }

        let target = {
            let s = self.state.lock();
            if s.order.is_empty() {
                return;
            }
            match s.at {
                Some(cur) if cur > 0 => Some(cur - 1),
                Some(0) if s.repeat == RepeatMode::All => Some(s.order.len() - 1),
                Some(_) => None,
                None => Some(0),
            }
        };

        match target {
            Some(pos) => self.spawn_open(pos, 0, true),
            None => self.seek_ms(0),
        }
    }

    fn seek_ms(&self, position_ms: u64) {
        if self.shut_down.load(Ordering::Acquire) {
            return;
        }
        let sgen = self.seek_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let (clamped_ms, duration_ms, should_fade, resume_after, suspended, no_stream) = {
            let mut s = self.state.lock();
            let clamped = if s.duration_ms > 0 {
                position_ms.min(s.duration_ms)
            } else {
                position_ms
            };
            s.position_ms = clamped;
            let dur_ms = s.duration_ms;
            if let Some(ref mut susp) = s.suspended {
                susp.position_ms = clamped;
                let was_playing = susp.was_playing;
                (clamped, dur_ms, false, was_playing, true, true)
            } else {
                let loading_or_unopened = s.loading || s.stream.is_none();
                let fade = s.playback_fade && s.playing && !loading_or_unopened;
                if fade {
                    s.seeking = true;
                }
                (clamped, dur_ms, fade, s.playing, false, loading_or_unopened)
            }
        };

        if suspended || no_stream {
            self.smtc.set_timeline(clamped_ms, duration_ms);
            self.publish_snapshot();
            return;
        }

        if should_fade {
            let _ = self.audio.pause(Some(DEFAULT_FADE_DURATION));
            self.publish_snapshot();

            if let Some(player) = self.arc_self() {
                self.rt.spawn(async move {
                    tokio::time::sleep(DEFAULT_FADE_DURATION + SEEK_FADE_GAP).await;
                    if player.shut_down.load(Ordering::Acquire)
                        || player.seek_gen.load(Ordering::Acquire) != sgen
                    {
                        return;
                    }
                    let resume = {
                        let mut s = player.state.lock();
                        if !s.seeking || player.seek_gen.load(Ordering::Acquire) != sgen {
                            return;
                        }
                        s.seeking = false;
                        s.position_ms = clamped_ms;
                        s.playing && resume_after
                    };
                    let fade_in = if resume {
                        Some(DEFAULT_FADE_DURATION)
                    } else {
                        None
                    };
                    let _ = player.audio.seek_ms(clamped_ms, resume, fade_in);
                    player.smtc.set_timeline(clamped_ms, duration_ms);
                    player.publish_snapshot();
                });
                return;
            }
        }

        let _ = self.audio.seek_ms(clamped_ms, resume_after, None);
        self.smtc.set_timeline(clamped_ms, duration_ms);
        self.publish_snapshot();
    }

    fn set_volume(&self, volume: f64) {
        {
            let mut s = self.state.lock();
            s.volume = volume.clamp(0.0, 1.0);
        }
        self.refresh_gain();
        self.publish_snapshot();
    }

    fn set_shuffle(&self, shuffle: bool) {
        {
            let mut s = self.state.lock();
            if s.shuffle == shuffle {
                return;
            }
            s.shuffle = shuffle;
            let current_idx = s.at.and_then(|pos| s.order.get(pos).copied());
            let len = s.queue.len();
            if shuffle {
                s.order = build_order(len, current_idx, true);
                if current_idx.is_some() && !s.order.is_empty() {
                    s.at = Some(0);
                }
            } else {
                s.order = (0..len).collect();
                if let Some(idx) = current_idx {
                    s.at = Some(idx);
                }
            }
            s.queue_version = s.queue_version.wrapping_add(1);
        }
        self.publish_snapshot();
    }

    fn set_repeat(&self, repeat: RepeatMode) {
        {
            let mut s = self.state.lock();
            s.repeat = repeat;
        }
        self.publish_snapshot();
    }

    fn set_quality(&self, quality: String) {
        if quality.is_empty() {
            return;
        }
        let reopen = {
            let mut s = self.state.lock();
            if s.quality == quality {
                return;
            }
            s.quality = quality.clone();
            match (s.at, s.stream.as_ref()) {
                (Some(at), Some(st)) if st.level != quality && s.suspended.is_none() => {
                    let pos = self.audio.position_ms().max(s.position_ms);
                    Some((at, pos, s.playing))
                }
                _ => None,
            }
        };
        if let Some((at, pos_ms, play)) = reopen {
            self.spawn_open(at, pos_ms, play);
        } else {
            self.publish_snapshot();
        }
    }

    fn set_volume_balance(&self, mode: VolumeBalanceMode) {
        {
            let mut s = self.state.lock();
            if s.volume_balance == mode {
                return;
            }
            s.volume_balance = mode;
        }
        self.refresh_gain();
        self.publish_snapshot();
    }

    fn set_playback_fade(&self, enabled: bool) {
        self.state.lock().playback_fade = enabled;
    }

    fn attach_radio(&self, radio_id: String, feed: Option<RadioFeedFn>) {
        {
            let mut s = self.state.lock();
            s.radio = radio_id;
            s.radio_feed = feed;
        }
        self.publish_snapshot();
    }

    fn snapshot(&self) -> PlaybackSnapshot {
        self.build_snapshot()
    }

    fn subscribe(&self) -> watch::Receiver<PlaybackSnapshot> {
        self.snapshot_tx.subscribe()
    }

    fn export_session(&self) -> Option<PlaybackSession> {
        let mut s = self.state.lock();
        if s.queue.is_empty() {
            return None;
        }
        let at = s.at?;
        let audio_pos = self.audio.position_ms();
        if !s.loading && !s.seeking && s.suspended.is_none() && (s.playing || audio_pos > 0) {
            s.position_ms = audio_pos;
        }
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
        if self.shut_down.load(Ordering::Acquire) || session.queue.is_empty() {
            return;
        }
        let len = session.queue.len();
        let valid_order = session.order.len() == len && {
            let mut seen = vec![false; len];
            session.order.iter().all(|&idx| {
                if idx < len && !seen[idx] {
                    seen[idx] = true;
                    true
                } else {
                    false
                }
            })
        };
        let order = if valid_order {
            session.order
        } else {
            build_order(len, None, session.shuffle)
        };
        let at = if session.at >= 0 && (session.at as usize) < order.len() {
            session.at as usize
        } else {
            0
        };
        let start_ms = session.position.max(0) as u64;

        {
            let mut s = self.state.lock();
            s.queue = session.queue;
            s.order = order;
            s.shuffle = session.shuffle;
            s.repeat = session.repeat;
            s.radio = session.radio;
            s.radio_feed = None;
            s.queue_version = s.queue_version.wrapping_add(1);
        }
        self.spawn_open(at, start_ms, false);
    }

    fn active_cache_path(&self) -> Option<PathBuf> {
        self.active_download
            .lock()
            .as_ref()
            .and_then(|d| d.active_file_path())
    }

    fn cache_directory(&self) -> Option<PathBuf> {
        self.cache.read().as_ref().map(|c| c.directory().to_path_buf())
    }

    fn set_cache_limit_bytes(&self, limit_bytes: u64) {
        self.cache_limit_bytes.store(limit_bytes, Ordering::Release);
        if let Some(c) = self.cache() {
            c.set_limit(limit_bytes);
        }
    }

    async fn suspend_for_cache_move(&self) -> Result<()> {
        self.open_gen.fetch_add(1, Ordering::AcqRel);
        self.seek_gen.fetch_add(1, Ordering::AcqRel);

        let had_track = {
            let mut s = self.state.lock();
            if let Some(at) = s.at {
                let pos = if s.loading || s.seeking {
                    s.position_ms
                } else {
                    self.audio.position_ms()
                };
                let was_playing = s.playing;
                s.position_ms = pos;
                s.playing = false;
                s.loading = false;
                s.seeking = false;
                s.suspended = Some(SuspendedState {
                    at,
                    position_ms: pos,
                    was_playing,
                });
                true
            } else {
                s.playing = false;
                s.loading = false;
                s.seeking = false;
                false
            }
        };

        let audio = Arc::clone(&self.audio);
        let dl = self.active_download.lock().take();
        let released = tokio::task::spawn_blocking(move || {
            audio.stop_track();
            if let Some(dl) = dl {
                dl.close();
                dl.wait_released(DOWNLOAD_RELEASE_TIMEOUT)
            } else {
                true
            }
        })
        .await
        .map_err(|e| LiltError::Audio(e.to_string()))?;

        if !released {
            return Err(LiltError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "timed out waiting for download handle release",
            )));
        }

        if had_track {
            self.smtc.set_playback_state(SmtcPlaybackState::Paused);
        }
        self.publish_snapshot();
        Ok(())
    }

    async fn resume_after_cache_move(&self, new_cache_dir: &Path) -> Result<()> {
        let limit = self.cache_limit_bytes.load(Ordering::Acquire);
        let new_cache = Cache::new(new_cache_dir.to_path_buf(), limit);
        *self.cache.write() = Some(new_cache);

        let susp = self.state.lock().suspended.take();
        if let Some(susp) = susp {
            self.spawn_open(susp.at, susp.position_ms, susp.was_playing);
        } else {
            self.publish_snapshot();
        }
        Ok(())
    }

    async fn shutdown(&self, fade: Duration) -> Result<()> {
        if self.shut_down.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        self.open_gen.fetch_add(1, Ordering::AcqRel);
        self.seek_gen.fetch_add(1, Ordering::AcqRel);
        self.poll_stop.store(true, Ordering::Release);

        let dl = self.active_download.lock().take();
        let smtc = Arc::clone(&self.smtc);
        let audio = Arc::clone(&self.audio);
        let poll = self.poll_thread.lock().take();

        tokio::task::spawn_blocking(move || {
            if let Some(handle) = poll {
                let _ = handle.join();
            }
            smtc.shutdown();
            let res = audio.shutdown(fade);
            if let Some(dl) = dl {
                dl.close();
                let _ = dl.wait_released(Duration::from_secs(1));
            }
            res
        })
        .await
        .map_err(|e| LiltError::Audio(e.to_string()))?
        .map_err(|e| LiltError::Audio(e.to_string()))?;

        {
            let mut s = self.state.lock();
            s.playing = false;
            s.loading = false;
            s.seeking = false;
        }
        self.publish_snapshot();
        Ok(())
    }
}

fn build_order(len: usize, pin: Option<usize>, shuffle: bool) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    if !shuffle || len <= 1 {
        return order;
    }
    if let Some(p) = pin {
        if p < len {
            order.swap(0, p);
            shuffle_slice(&mut order[1..]);
            return order;
        }
    }
    shuffle_slice(&mut order);
    order
}

fn shuffle_slice(slice: &mut [usize]) {
    static SEED_SEQ: AtomicU64 = AtomicU64::new(0x9e37_79b9_7f4a_7c15);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let mut state = nanos ^ SEED_SEQ.fetch_add(0xbf58_476d_1ce4_e5b9, Ordering::Relaxed);
    for i in (1..slice.len()).rev() {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        let j = (z as usize) % (i + 1);
        slice.swap(i, j);
    }
}

fn next_index_in(
    order: &[usize],
    at: Option<usize>,
    repeat: RepeatMode,
    manual: bool,
) -> Option<usize> {
    if order.is_empty() {
        return None;
    }
    let Some(cur) = at else {
        return Some(0);
    };
    if !manual && repeat == RepeatMode::One {
        return Some(cur);
    }
    if cur + 1 < order.len() {
        return Some(cur + 1);
    }
    if repeat == RepeatMode::All {
        return Some(0);
    }
    None
}
