use std::collections::HashSet;
use std::sync::Arc;

use gpui::{Context, UniformListScrollHandle};
use lilt_core::{
    AudioEngine, Comment, FmMode, LyricFrameSnapshot, LyricLine, LyricsOverlayBridge, MusicApi,
    PlaybackSnapshot, Track, WinShellBridge,
};

use crate::state::app_model::spawn_tokio;

#[derive(Debug, Clone, Default)]
pub struct PickedUpState {
    pub track_id: i64,
    pub heard: String,
}

#[derive(Debug, Clone, Default)]
pub struct CommentsState {
    pub track_id: i64,
    pub hot: Vec<Comment>,
    pub latest: Vec<Comment>,
    seen: HashSet<i64>,
    pub offset: usize,
    pub total: i32,
    pub more: bool,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
}

pub struct PlayerEntity {
    audio: Arc<dyn AudioEngine>,
    api: Arc<dyn MusicApi>,
    lyrics_overlay: Option<Arc<dyn LyricsOverlayBridge>>,
    win_shell: Option<Arc<dyn WinShellBridge>>,

    pub snapshot: PlaybackSnapshot,
    pub lyrics: Vec<LyricLine>,
    pub lyric_snapshot: Option<LyricFrameSnapshot>,
    pub lyrics_loaded: bool,
    last_track_id: i64,

    pub fm_mode: FmMode,
    pub radio_starting: bool,
    pub picked_up: Option<PickedUpState>,
    pub muted_from: f64,

    pub now_playing_open: bool,
    pub queue_drawer_open: bool,
    pub volume_open: bool,
    pub queue_scroll_handle: UniformListScrollHandle,

    pub comments: CommentsState,
    on_toast: Option<Arc<dyn Fn(&mut gpui::App, String) + Send + Sync>>,
}

impl PlayerEntity {
    pub fn new(
        audio: Arc<dyn AudioEngine>,
        api: Arc<dyn MusicApi>,
        lyrics_overlay: Option<Arc<dyn LyricsOverlayBridge>>,
        win_shell: Option<Arc<dyn WinShellBridge>>,
    ) -> Self {
        let snapshot = audio.snapshot();
        Self {
            audio,
            api,
            lyrics_overlay,
            win_shell,
            snapshot,
            lyrics: Vec::new(),
            lyric_snapshot: None,
            lyrics_loaded: false,
            last_track_id: 0,
            fm_mode: FmMode::Default,
            radio_starting: false,
            picked_up: None,
            muted_from: 0.5,
            now_playing_open: false,
            queue_drawer_open: false,
            volume_open: false,
            queue_scroll_handle: UniformListScrollHandle::new(),
            comments: CommentsState::default(),
            on_toast: None,
        }
    }

    pub fn set_on_toast(&mut self, cb: Arc<dyn Fn(&mut gpui::App, String) + Send + Sync>) {
        self.on_toast = Some(cb);
    }

    /// Starts watching `AudioEngine::subscribe()` so UI updates reactively without polling.
    pub fn start_watching(&mut self, cx: &mut Context<Self>) {
        let mut rx = self.audio.subscribe();
        let (tx_ui, rx_ui) = async_channel::unbounded::<PlaybackSnapshot>();
        crate::state::app_model::tokio_handle().spawn(async move {
            loop {
                if rx.changed().await.is_err() {
                    break;
                }
                let snap = rx.borrow().clone();
                if tx_ui.send(snap).await.is_err() {
                    break;
                }
            }
        });

        cx.spawn(async move |this, cx| {
            while let Ok(snap) = rx_ui.recv().await {
                let Ok(_) = this.update(cx, |p, cx| {
                    p.apply_snapshot(snap, cx);
                }) else {
                    break;
                };
            }
        })
        .detach();
    }

    pub fn apply_snapshot(&mut self, snap: PlaybackSnapshot, cx: &mut Context<Self>) {
        let track_id = snap.current.as_ref().map_or(0, |t| t.id);
        let track_changed = track_id != self.last_track_id;
        self.last_track_id = track_id;
        self.snapshot = snap;

        if let Some(ref picked) = self.picked_up {
            if track_id != picked.track_id || self.snapshot.playing {
                self.picked_up = None;
            }
        }

        if let Some(ref shell) = self.win_shell {
            let can_prev = self.snapshot.at.is_some_and(|i| i > 0);
            let can_next = self
                .snapshot
                .at
                .is_some_and(|i| i + 1 < self.snapshot.order.len());
            let _ = shell.update_thumbnail_bar(self.snapshot.playing, can_prev, can_next);
        }

        if track_changed {
            self.lyrics.clear();
            self.lyric_snapshot = None;
            self.lyrics_loaded = false;
            if let Some(ref track) = self.snapshot.current.clone() {
                self.load_track_lyrics(track, cx);
            }
        }

        self.update_lyric_snapshot();
        cx.notify();
    }

    fn load_track_lyrics(&mut self, track: &Track, cx: &mut Context<Self>) {
        let tr = track.clone();
        let track_id = tr.id;
        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.track_lyrics(&tr).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(payload)) = rx.recv().await {
                let _ = this.update(cx, |p, cx| {
                    if p.last_track_id != track_id {
                        return;
                    }
                    p.lyrics_loaded = true;
                    // Basic LRC line extraction when lilt-lyrics parser is integrated by apps/lilt-desktop or directly.
                    p.lyrics = parse_basic_lrc(&payload.lrc, &payload.translation);
                    p.update_lyric_snapshot();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn update_lyric_snapshot(&mut self) {
        let Some(ref cur) = self.snapshot.current else {
            self.lyric_snapshot = None;
            return;
        };
        let pos = self.snapshot.position_ms;
        let active_idx = self
            .lyrics
            .iter()
            .rposition(|l| l.at_ms <= pos);
        let current_line = active_idx.and_then(|i| self.lyrics.get(i).cloned());
        let next_line = active_idx.and_then(|i| self.lyrics.get(i + 1).cloned());
        let primary_text = current_line
            .as_ref()
            .map(|l| l.text.clone())
            .unwrap_or_else(|| cur.name.clone());
        let secondary_text = current_line
            .as_ref()
            .map(|l| l.translation.clone())
            .filter(|t| !t.is_empty())
            .or_else(|| next_line.as_ref().map(|l| l.text.clone()))
            .unwrap_or_default();

        let snap = LyricFrameSnapshot {
            track_id: cur.id,
            track_title: cur.name.clone(),
            artist_names: cur.artist_names(),
            playing: self.snapshot.playing,
            instrumental: self.lyrics_loaded && self.lyrics.is_empty(),
            lyrics_loaded: self.lyrics_loaded,
            position_ms: pos,
            duration_ms: self.snapshot.duration_ms,
            active_line_index: active_idx,
            current_line,
            next_line,
            current_word_progress: Vec::new(),
            primary_text,
            secondary_text,
            primary_progress: 0.0,
            revision: self.snapshot.queue_version,
            ..LyricFrameSnapshot::default()
        };
        if let Some(ref bridge) = self.lyrics_overlay {
            let _ = bridge.update_lyrics(&snap);
        }
        self.lyric_snapshot = Some(snap);
    }

    pub fn play_queue(&mut self, tracks: Vec<Track>, start_index: usize, cx: &mut Context<Self>) {
        self.audio.play_queue(tracks, start_index);
        self.apply_snapshot(self.audio.snapshot(), cx);
    }

    pub fn play_track(&mut self, track: Track, cx: &mut Context<Self>) {
        self.audio.play_track(track);
        self.apply_snapshot(self.audio.snapshot(), cx);
    }

    pub fn enqueue_next(&mut self, track: Track, cx: &mut Context<Self>) {
        self.audio.enqueue_next(track);
        self.apply_snapshot(self.audio.snapshot(), cx);
    }

    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        self.audio.toggle_play();
        self.apply_snapshot(self.audio.snapshot(), cx);
    }

    pub fn next(&mut self, cx: &mut Context<Self>) {
        self.audio.next();
        self.apply_snapshot(self.audio.snapshot(), cx);
    }

    pub fn previous(&mut self, cx: &mut Context<Self>) {
        self.audio.previous();
        self.apply_snapshot(self.audio.snapshot(), cx);
    }

    pub fn seek_ms(&mut self, ms: u64, cx: &mut Context<Self>) {
        self.audio.seek_ms(ms);
        self.apply_snapshot(self.audio.snapshot(), cx);
    }

    pub fn set_volume(&mut self, vol: f64, cx: &mut Context<Self>) {
        let v = vol.clamp(0.0, 1.0);
        self.audio.set_volume(v);
        self.apply_snapshot(self.audio.snapshot(), cx);
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        if self.snapshot.volume > 0.0 {
            self.muted_from = self.snapshot.volume;
            self.set_volume(0.0, cx);
        } else {
            self.set_volume(self.muted_from.max(0.5), cx);
        }
    }

    pub fn toggle_shuffle(&mut self, cx: &mut Context<Self>) {
        let next = !self.snapshot.shuffle;
        self.audio.set_shuffle(next);
        self.apply_snapshot(self.audio.snapshot(), cx);
    }

    pub fn cycle_repeat(&mut self, cx: &mut Context<Self>) {
        use lilt_core::RepeatMode;
        let next = match self.snapshot.repeat {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        };
        self.audio.set_repeat(next);
        self.apply_snapshot(self.audio.snapshot(), cx);
    }

    pub fn remove_from_queue(&mut self, queue_index: usize, cx: &mut Context<Self>) {
        let mut queue = self.snapshot.queue.clone();
        if queue_index >= queue.len() {
            return;
        }
        queue.remove(queue_index);
        if queue.is_empty() {
            self.audio.pause();
            self.audio.play_queue(Vec::new(), 0);
            self.now_playing_open = false;
            self.queue_drawer_open = false;
        } else {
            let next_idx = self.snapshot.at.unwrap_or(0).min(queue.len() - 1);
            self.audio.play_queue(queue, next_idx);
        }
        self.apply_snapshot(self.audio.snapshot(), cx);
    }

    pub fn start_personal_fm(&mut self, cx: &mut Context<Self>) {
        if self.radio_starting {
            return;
        }
        self.radio_starting = true;
        let mode = self.fm_mode;
        cx.notify();

        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.personal_fm(mode).await });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |p, cx| {
                p.radio_starting = false;
                match res {
                    Ok(tracks) => {
                        let playable: Vec<Track> =
                            tracks.into_iter().filter(|t| t.playable()).collect();
                        if playable.is_empty() {
                            if let Some(cb) = p.on_toast.clone() {
                                cx.defer(move |cx| cb(cx, "电台暂时无法播放，请稍后再试".into()));
                            }
                        } else {
                            let radio_id = format!("fm:{mode:?}").to_lowercase();
                            p.audio.attach_radio(radio_id, None);
                            p.audio.play_queue(playable, 0);
                            p.apply_snapshot(p.audio.snapshot(), cx);
                        }
                    }
                    Err(_) => {
                        if let Some(cb) = p.on_toast.clone() {
                            cx.defer(move |cx| cb(cx, "电台暂时无法播放，请稍后再试".into()));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn exit_radio(&mut self, cx: &mut Context<Self>) {
        if self.snapshot.radio.is_empty() {
            return;
        }
        self.audio.attach_radio(String::new(), None);
        self.apply_snapshot(self.audio.snapshot(), cx);
        if let Some(cb) = self.on_toast.clone() {
            cx.defer(move |cx| cb(cx, "已退出电台".into()));
        }
    }

    pub fn load_comments_for(&mut self, track_id: i64, cx: &mut Context<Self>) {
        if self.comments.track_id != track_id {
            self.comments = CommentsState {
                track_id,
                ..CommentsState::default()
            };
        }
        if self.comments.loading || (self.comments.loaded && !self.comments.more) {
            return;
        }
        self.comments.loading = true;
        self.comments.error = None;
        let offset = self.comments.offset;
        cx.notify();

        let api = Arc::clone(&self.api);
        let thread_id = track_id.to_string();
        let rx = spawn_tokio(async move { api.thread_comments(&thread_id, offset, 30).await });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |p, cx| {
                if p.comments.track_id != track_id {
                    return;
                }
                p.comments.loading = false;
                match res {
                    Ok(page) => {
                        p.comments.loaded = true;
                        if offset == 0 {
                            p.comments.hot = page.hot;
                        }
                        let added = page.latest.len();
                        for cm in page.latest {
                            if p.comments.seen.insert(cm.id) {
                                p.comments.latest.push(cm);
                            }
                        }
                        p.comments.offset = offset + added;
                        p.comments.total = page.total;
                        p.comments.more = page.more && added > 0;
                    }
                    Err(_) => {
                        p.comments.error = Some("评论加载失败".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn parse_basic_lrc(lrc: &str, translation: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw in lrc.lines() {
        let raw = raw.trim();
        if !raw.starts_with('[') {
            continue;
        }
        if let Some(end_bracket) = raw.find(']') {
            let ts = &raw[1..end_bracket];
            let text = raw[end_bracket + 1..].trim();
            if let Some(at_ms) = parse_lrc_timestamp(ts) {
                lines.push(LyricLine {
                    at_ms,
                    end_ms: at_ms + 4000,
                    text: text.to_string(),
                    translation: String::new(),
                    words: Vec::new(),
                    timed: false,
                });
            }
        }
    }
    lines.sort_by_key(|l| l.at_ms);
    for i in 0..lines.len().saturating_sub(1) {
        lines[i].end_ms = lines[i + 1].at_ms;
    }
    if !translation.is_empty() {
        for raw in translation.lines() {
            let raw = raw.trim();
            if let Some(end_b) = raw.strip_prefix('[').and_then(|s| s.find(']')) {
                let ts = &raw[1..1 + end_b];
                let trans_text = raw[2 + end_b..].trim();
                if let Some(at_ms) = parse_lrc_timestamp(ts) {
                    if let Some(line) = lines.iter_mut().find(|l| l.at_ms == at_ms) {
                        line.translation = trans_text.to_string();
                    }
                }
            }
        }
    }
    lines
}

fn parse_lrc_timestamp(ts: &str) -> Option<u64> {
    let (mins_str, rest) = ts.split_once(':')?;
    let mins: u64 = mins_str.parse().ok()?;
    let (secs_str, frac_str) = rest.split_once('.').unwrap_or((rest, "0"));
    let secs: u64 = secs_str.parse().ok()?;
    let ms: u64 = match frac_str.len() {
        0 => 0,
        1 => frac_str.parse::<u64>().ok()? * 100,
        2 => frac_str.parse::<u64>().ok()? * 10,
        _ => frac_str[..3].parse::<u64>().ok()?,
    };
    Some(mins * 60_000 + secs * 1_000 + ms)
}
