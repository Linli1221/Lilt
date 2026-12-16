use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    div, img, prelude::*, px, AnyElement, App, Context, FontWeight, MouseButton, ObjectFit,
    RenderImage, SharedString, Task, Window,
};
use lilt_core::{
    is_lossless_level, BackdropStyle, LyricFrameSnapshot, LyricLine, PlaybackSnapshot, Settings,
    Track,
};
use lilt_lyrics::{effective_lyrics_font_size, line_index_at};

use crate::backdrop::BackdropController;
use crate::color::{decode_cover_to_render_image, radix, RgbaColor};
use crate::cover::{step_dir, CoverInteractionState};
use crate::lyrics_pane::{
    render_lyrics_pane, LyricsPaneState, LYRICS_FONT_SIZE_DEFAULT, LYRICS_FONT_SIZE_MAX,
    LYRICS_FONT_SIZE_MIN,
};
use crate::quiet_hover::QuietHoverState;
use crate::stage_styles::{render_stage_visualizer, StageStyle, STAGE_STYLES};
use crate::transition::{smoothstep, NowPlayingTransition, StageRect};

const DELAYED_TRIM_WAIT: Duration = Duration::from_secs(1);
const DELAYED_TRIM_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StagePane {
    #[default]
    Lyrics,
    Stage,
    Queue,
    Wall,
    Comments,
}

impl StagePane {
    pub fn label(self) -> &'static str {
        match self {
            Self::Lyrics => "歌词",
            Self::Stage => "律动",
            Self::Queue => "播放列表",
            Self::Wall => "选歌",
            Self::Comments => "评论",
        }
    }

    pub const ALL: &'static [Self] = &[
        Self::Lyrics,
        Self::Stage,
        Self::Queue,
        Self::Wall,
        Self::Comments,
    ];
}

#[derive(Debug, Clone, PartialEq)]
pub enum StageAction {
    Play,
    Pause,
    TogglePlay,
    Next,
    Prev,
    SeekMs(u64),
    SetVolume(f64),
    ToggleLike(i64),
    ExitRadio,
    Close,
    SelectPane(StagePane),
    SetStageStyle(StageStyle),
    SetStageSparks(bool),
    SetLyricsFontSize(f64),
}

pub type ActionCallback = Arc<dyn Fn(StageAction, &mut Window, &mut App) + Send + Sync>;
pub type PaneSlotBuilder = Arc<dyn Fn(&mut Window, &mut App) -> AnyElement + Send + Sync>;
pub type TrackMenuSlotBuilder =
    Arc<dyn Fn(&Track, &mut Window, &mut App) -> AnyElement + Send + Sync>;

#[derive(Clone, Default)]
pub struct StageSlotBuilders {
    pub queue_pane: Option<PaneSlotBuilder>,
    pub wall_pane: Option<PaneSlotBuilder>,
    pub comments_pane: Option<PaneSlotBuilder>,
    pub song_menu: Option<TrackMenuSlotBuilder>,
}

/// Standalone GPUI view for rendering the shader backdrop.
pub struct BackdropView {
    pub controller: BackdropController,
    playing: bool,
    bass_energy: f32,
    opacity: f32,
}

impl Default for BackdropView {
    fn default() -> Self {
        Self::new()
    }
}

impl BackdropView {
    pub fn new() -> Self {
        Self {
            controller: BackdropController::new(),
            playing: false,
            bass_energy: 0.0,
            opacity: 1.0,
        }
    }

    pub fn set_playback(&mut self, playing: bool, bass_energy: f32, cx: &mut Context<Self>) {
        self.playing = playing;
        self.bass_energy = bass_energy;
        cx.notify();
    }

    pub fn set_style(&mut self, style: BackdropStyle, cx: &mut Context<Self>) {
        self.controller.set_style(style);
        cx.notify();
    }

    pub fn set_opacity(&mut self, opacity: f32) {
        self.opacity = opacity.clamp(0.0, 1.0);
    }

    pub fn trim(&mut self, mut window: Option<&mut Window>, cx: &mut Context<Self>) {
        for dead in self.controller.release_and_trim() {
            cx.drop_image(dead, window.as_deref_mut());
        }
        cx.notify();
    }
}

impl Render for BackdropView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let viewport = window.viewport_size();
        let scale = window.scale_factor();
        let w = f32::from(viewport.width).max(1.0);
        let h = f32::from(viewport.height).max(1.0);

        let outcome =
            self.controller
                .update_frame(now, w, h, scale, self.playing, self.bass_energy);
        for dead in self.controller.drain_retired_images() {
            cx.drop_image(dead, Some(window));
        }

        let layers = self.controller.paint_layers(now, self.opacity);
        if let Ok(status) = outcome {
            if status.animating || status.fading {
                window.request_animation_frame();
            }
        }

        render_backdrop_layers(layers)
    }
}

fn render_backdrop_layers(layers: Vec<crate::backdrop::BackdropLayer>) -> AnyElement {
    let mut container = div().absolute().inset_0().overflow_hidden();
    for layer in layers {
        container = container.child(
            div()
                .absolute()
                .inset_0()
                .opacity(layer.alpha)
                .child(img(layer.image).size_full().object_fit(ObjectFit::Fill)),
        );
    }
    container.into_any_element()
}

/// Complete Now Playing GPUI view owning the D3D11 backdrop, interactive cover,
/// word-by-word lyrics, Folia stage visualizers, quiet-hover header, and VRAM trim.
pub struct StageView {
    pub backdrop: BackdropController,
    pub transition: NowPlayingTransition,
    pub cover: CoverInteractionState,
    pub quiet_hover: QuietHoverState,
    pub lyrics_state: LyricsPaneState,
    playback: PlaybackSnapshot,
    lines: Vec<LyricLine>,
    lyric_snapshot: LyricFrameSnapshot,
    lyrics_loaded: bool,
    pane: StagePane,
    stage_style: StageStyle,
    stage_sparks: bool,
    lyrics_font_size: f64,
    liked: bool,
    reduce_motion: bool,
    window_hidden: bool,
    lyrics_size_open: bool,
    stage_style_open: bool,
    last_cover_key: Option<Vec<u8>>,
    pending_drop_images: Vec<Arc<RenderImage>>,
    delayed_trim_task: Option<Task<()>>,
    last_delayed_trim_at: Option<Instant>,
    on_action: Option<ActionCallback>,
    slots: StageSlotBuilders,
}

impl StageView {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            backdrop: BackdropController::new(),
            transition: NowPlayingTransition::new(),
            cover: CoverInteractionState::new(),
            quiet_hover: QuietHoverState::new(),
            lyrics_state: LyricsPaneState::new(),
            playback: PlaybackSnapshot::default(),
            lines: Vec::new(),
            lyric_snapshot: LyricFrameSnapshot::default(),
            lyrics_loaded: false,
            pane: StagePane::Lyrics,
            stage_style: StageStyle::Classic,
            stage_sparks: false,
            lyrics_font_size: LYRICS_FONT_SIZE_DEFAULT as f64,
            liked: false,
            reduce_motion: false,
            window_hidden: false,
            lyrics_size_open: false,
            stage_style_open: false,
            last_cover_key: None,
            pending_drop_images: Vec::new(),
            delayed_trim_task: None,
            last_delayed_trim_at: None,
            on_action: None,
            slots: StageSlotBuilders::default(),
        }
    }

    pub fn set_on_action(
        &mut self,
        cb: impl Fn(StageAction, &mut Window, &mut App) + Send + Sync + 'static,
    ) {
        self.on_action = Some(Arc::new(cb));
    }

    pub fn set_slots(&mut self, slots: StageSlotBuilders) {
        self.slots = slots;
    }

    pub fn set_from_rect(&mut self, rect: StageRect) {
        self.transition.set_from_rect(rect);
    }

    pub fn set_liked(&mut self, liked: bool, cx: &mut Context<Self>) {
        if self.liked != liked {
            self.liked = liked;
            cx.notify();
        }
    }

    pub fn set_reduce_motion(&mut self, reduce: bool, cx: &mut Context<Self>) {
        if self.reduce_motion != reduce {
            self.reduce_motion = reduce;
            self.backdrop.set_reduce_motion(reduce);
            cx.notify();
        }
    }

    pub fn set_playback(&mut self, snapshot: &PlaybackSnapshot, cx: &mut Context<Self>) {
        let track_id = snapshot.current.as_ref().map_or(0, |t| t.id);
        let prev_track = self.playback.current.as_ref().map_or(0, |t| t.id);
        if track_id != prev_track {
            self.lyrics_state.on_track_change(track_id);
            let new_ix = snapshot.at.unwrap_or(0);
            if self.cover.track_id != 0 && track_id != self.cover.track_id {
                let _dir = step_dir(self.cover.queue_index, new_ix, snapshot.order.len());
            }
            self.cover.track_id = track_id;
            self.cover.queue_index = new_ix;
        }
        self.playback = snapshot.clone();
        self.lyric_snapshot.position_ms = snapshot.position_ms;
        self.lyric_snapshot.playing = snapshot.playing;
        cx.notify();
    }

    pub fn set_lyrics(
        &mut self,
        lines: &[LyricLine],
        snapshot: Option<&LyricFrameSnapshot>,
        loaded: bool,
        cx: &mut Context<Self>,
    ) {
        self.lines = lines.to_vec();
        self.lyrics_loaded = loaded;
        if let Some(snap) = snapshot {
            self.lyric_snapshot = snap.clone();
        } else {
            self.lyric_snapshot.lyrics_loaded = loaded;
            self.lyric_snapshot.instrumental = loaded && lines.is_empty();
            self.lyric_snapshot.active_line_index =
                line_index_at(&self.lines, self.playback.position_ms);
        }
        self.lyrics_state
            .sync_follow(self.lyric_snapshot.active_line_index);
        cx.notify();
    }

    pub fn set_cover_bytes(&mut self, bytes: Option<&[u8]>, track_id: i64, cx: &mut Context<Self>) {
        let same_bytes = match (bytes, &self.last_cover_key) {
            (Some(b), Some(prev)) => b == prev.as_slice(),
            (None, None) => true,
            _ => false,
        };
        if same_bytes && self.cover.track_id == track_id {
            return;
        }
        self.last_cover_key = bytes.map(|b| b.to_vec());

        if let Some(old) = self.cover.image.take() {
            self.pending_drop_images.push(old);
        }

        let now = Instant::now();
        if let Some(raw) = bytes {
            if let Some((render_img, dyn_img)) = decode_cover_to_render_image(raw) {
                self.cover.image = Some(render_img);
                self.backdrop
                    .set_track_cover(now, track_id, Some(&dyn_img), Some(raw));
            } else {
                self.backdrop.set_track_cover(now, track_id, None, None);
            }
        } else {
            self.backdrop.set_track_cover(now, track_id, None, None);
        }
        cx.notify();
    }

    pub fn set_settings(&mut self, settings: &Settings, cx: &mut Context<Self>) {
        self.backdrop.set_style(settings.effective_backdrop_style());
        self.stage_style = StageStyle::from_settings_str(&settings.stage_style);
        self.stage_sparks = settings.stage_sparks;
        self.lyrics_font_size = effective_lyrics_font_size(settings);
        if self.pane == StagePane::Lyrics && settings.lyrics_stage {
            self.pane = StagePane::Stage;
        }
        cx.notify();
    }

    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        let want = open && self.playback.current.is_some();
        self.transition.set_open(want);
        if !want {
            self.lyrics_size_open = false;
            self.stage_style_open = false;
        }
        cx.notify();
    }

    pub fn is_open(&self) -> bool {
        self.transition.target_open()
    }

    pub fn active_pane(&self) -> StagePane {
        self.pane
    }

    pub fn set_pane(&mut self, pane: StagePane, cx: &mut Context<Self>) {
        if self.pane != pane {
            self.pane = pane;
            if pane != StagePane::Lyrics {
                self.lyrics_size_open = false;
            }
            if pane != StagePane::Stage {
                self.stage_style_open = false;
            }
            cx.notify();
        }
    }

    /// Suspends or resumes backdrop/GPU allocations when window is minimized or hidden to tray.
    pub fn set_window_hidden(
        &mut self,
        hidden: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.window_hidden == hidden {
            return;
        }
        self.window_hidden = hidden;
        if hidden {
            self.lyrics_state.on_window_hidden();
            self.trim_resources_inner(window, cx, false);
            self.schedule_delayed_trim(cx);
        } else {
            self.delayed_trim_task = None;
            if !self.lyrics_state.manual_browse {
                self.lyrics_state.resume_follow_pending = true;
            }
            cx.notify();
        }
    }

    /// Immediately drops unreferenced cover/backdrop `RenderImage`s, releases offscreen
    /// D3D11 render targets, and calls `IDXGIDevice3::Trim()`.
    pub fn trim_resources(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.trim_resources_inner(window, cx, true);
    }

    fn trim_resources_inner(
        &mut self,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
        drop_cover: bool,
    ) {
        if drop_cover {
            if let Some(old) = self.cover.image.take() {
                self.pending_drop_images.push(old);
            }
            self.last_cover_key = None;
        }
        for dead in self.backdrop.release_and_trim() {
            self.pending_drop_images.push(dead);
        }
        for dead in self.pending_drop_images.drain(..) {
            cx.drop_image(dead, window.as_deref_mut());
        }
        cx.notify();
    }

    fn schedule_delayed_trim(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if let Some(last) = self.last_delayed_trim_at {
            if now.saturating_duration_since(last) < DELAYED_TRIM_COOLDOWN {
                return;
            }
        }
        self.delayed_trim_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(DELAYED_TRIM_WAIT).await;
            let _ = weak.update(cx, |this, cx| {
                if !this.window_hidden {
                    return;
                }
                let fired_at = cx.background_executor().now();
                if let Some(last) = this.last_delayed_trim_at {
                    if fired_at.saturating_duration_since(last) < DELAYED_TRIM_COOLDOWN {
                        return;
                    }
                }
                this.last_delayed_trim_at = Some(fired_at);
                this.trim_resources_inner(None, cx, true);
            });
        }));
    }

    fn emit_action(&self, action: StageAction, window: &mut Window, cx: &mut App) {
        if let Some(cb) = self.on_action.clone() {
            window.defer(cx, move |window, cx| {
                cb(action, window, cx);
            });
        }
    }

    fn flush_dropped_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for dead in self.backdrop.drain_retired_images() {
            self.pending_drop_images.push(dead);
        }
        for dead in self.pending_drop_images.drain(..) {
            cx.drop_image(dead, Some(window));
        }
    }

    fn render_header(&self, reveal_alpha: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.pane;
        let lyrics_size_open = self.lyrics_size_open;
        let stage_style_open = self.stage_style_open;

        let mut tabs_row = div().flex().flex_row().items_center().gap(px(20.0));
        for &tab in StagePane::ALL {
            let selected = pane == tab;
            let label = tab.label();
            tabs_row = tabs_row.child(
                div()
                    .id(SharedString::from(format!("np-tab-{label}")))
                    .h(px(30.0))
                    .px(px(6.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(13.0))
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(
                        RgbaColor::WHITE
                            .with_alpha(if selected { 1.0 } else { 0.46 })
                            .to_hsla(),
                    )
                    .hover(|s| s.text_color(RgbaColor::WHITE.with_alpha(0.86).to_hsla()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_pane(tab, cx);
                        this.emit_action(StageAction::SelectPane(tab), window, cx);
                    }))
                    .child(label)
                    .children(selected.then(|| {
                        div()
                            .mt(px(2.0))
                            .w(px(16.0))
                            .h(px(2.0))
                            .rounded_full()
                            .bg(RgbaColor::WHITE.with_alpha(0.92).to_hsla())
                    })),
            );
        }

        let right_tool = match pane {
            StagePane::Lyrics => Some(
                div()
                    .id("np-lyrics-size-btn")
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .bg(RgbaColor::WHITE
                        .with_alpha(if lyrics_size_open { 0.14 } else { 0.0 })
                        .to_hsla())
                    .hover(|s| s.bg(RgbaColor::WHITE.with_alpha(0.10).to_hsla()))
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(
                        RgbaColor::WHITE
                            .with_alpha(if lyrics_size_open { 1.0 } else { 0.65 })
                            .to_hsla(),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.lyrics_size_open = !this.lyrics_size_open;
                        this.stage_style_open = false;
                        cx.notify();
                    }))
                    .child("Aa")
                    .into_any_element(),
            ),
            StagePane::Stage => Some(
                div()
                    .id("np-stage-style-btn")
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .bg(RgbaColor::WHITE
                        .with_alpha(if stage_style_open { 0.14 } else { 0.0 })
                        .to_hsla())
                    .hover(|s| s.bg(RgbaColor::WHITE.with_alpha(0.10).to_hsla()))
                    .text_size(px(13.0))
                    .font_weight(if stage_style_open {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(
                        RgbaColor::WHITE
                            .with_alpha(if stage_style_open { 1.0 } else { 0.72 })
                            .to_hsla(),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stage_style_open = !this.stage_style_open;
                        this.lyrics_size_open = false;
                        cx.notify();
                    }))
                    .child(self.stage_style.label())
                    .into_any_element(),
            ),
            _ => None,
        };

        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(52.0))
            .px(px(20.0))
            .opacity(reveal_alpha)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(with_test_selector(
                div()
                    .id("np-collapse-btn")
                    .w(px(34.0))
                    .h(px(30.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(RgbaColor::WHITE.with_alpha(0.12).to_hsla()))
                    .text_size(px(15.0))
                    .text_color(RgbaColor::WHITE.with_alpha(0.72).to_hsla())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_open(false, cx);
                        this.emit_action(StageAction::Close, window, cx);
                    }))
                    .child("⌄"),
                "np-collapse-btn",
            ))
            .child(tabs_row)
            .child(
                div()
                    .min_w(px(48.0))
                    .flex()
                    .justify_end()
                    .children(right_tool),
            )
    }

    fn render_popovers(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.lyrics_size_open && self.pane == StagePane::Lyrics {
            let cur_size = self.lyrics_font_size;
            return Some(
                div()
                    .id("lyrics-size-popover")
                    .absolute()
                    .top(px(56.0))
                    .right(px(20.0))
                    .w(px(252.0))
                    .p(px(16.0))
                    .rounded(px(14.0))
                    .bg(radix::INK.with_alpha(0.82).to_hsla())
                    .border_1()
                    .border_color(RgbaColor::WHITE.with_alpha(0.16).to_hsla())
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(RgbaColor::WHITE.with_alpha(0.92).to_hsla())
                                    .child("歌词字号"),
                            )
                            .child(
                                div()
                                    .px(px(8.0))
                                    .py(px(2.0))
                                    .rounded_full()
                                    .bg(RgbaColor::WHITE.with_alpha(0.10).to_hsla())
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(RgbaColor::WHITE.with_alpha(0.8).to_hsla())
                                    .child(format!("{cur_size:.0}")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("lyrics-size-dec")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(8.0))
                                    .bg(RgbaColor::WHITE.with_alpha(0.08).to_hsla())
                                    .hover(|s| s.bg(RgbaColor::WHITE.with_alpha(0.16).to_hsla()))
                                    .cursor_pointer()
                                    .text_color(RgbaColor::WHITE.to_hsla())
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let next = (cur_size - 2.0).clamp(
                                            LYRICS_FONT_SIZE_MIN as f64,
                                            LYRICS_FONT_SIZE_MAX as f64,
                                        );
                                        this.lyrics_font_size = next;
                                        this.emit_action(
                                            StageAction::SetLyricsFontSize(next),
                                            window,
                                            cx,
                                        );
                                        cx.notify();
                                    }))
                                    .child("A-"),
                            )
                            .child(
                                div()
                                    .id("lyrics-size-reset")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(8.0))
                                    .hover(|s| s.bg(RgbaColor::WHITE.with_alpha(0.12).to_hsla()))
                                    .cursor_pointer()
                                    .text_size(px(12.0))
                                    .text_color(RgbaColor::WHITE.with_alpha(0.75).to_hsla())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let def = LYRICS_FONT_SIZE_DEFAULT as f64;
                                        this.lyrics_font_size = def;
                                        this.emit_action(
                                            StageAction::SetLyricsFontSize(def),
                                            window,
                                            cx,
                                        );
                                        cx.notify();
                                    }))
                                    .child("恢复默认"),
                            )
                            .child(
                                div()
                                    .id("lyrics-size-inc")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(8.0))
                                    .bg(RgbaColor::WHITE.with_alpha(0.08).to_hsla())
                                    .hover(|s| s.bg(RgbaColor::WHITE.with_alpha(0.16).to_hsla()))
                                    .cursor_pointer()
                                    .text_color(RgbaColor::WHITE.to_hsla())
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let next = (cur_size + 2.0).clamp(
                                            LYRICS_FONT_SIZE_MIN as f64,
                                            LYRICS_FONT_SIZE_MAX as f64,
                                        );
                                        this.lyrics_font_size = next;
                                        this.emit_action(
                                            StageAction::SetLyricsFontSize(next),
                                            window,
                                            cx,
                                        );
                                        cx.notify();
                                    }))
                                    .child("A+"),
                            ),
                    )
                    .into_any_element(),
            );
        }

        if self.stage_style_open && self.pane == StagePane::Stage {
            let mut menu = div()
                .id("stage-style-popover")
                .absolute()
                .top(px(56.0))
                .right(px(20.0))
                .w(px(208.0))
                .p(px(6.0))
                .rounded(px(14.0))
                .bg(radix::INK.with_alpha(0.82).to_hsla())
                .border_1()
                .border_color(RgbaColor::WHITE.with_alpha(0.16).to_hsla())
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(RgbaColor::WHITE.with_alpha(0.4).to_hsla())
                        .child("律动样式"),
                );

            for &st in STAGE_STYLES {
                let selected = self.stage_style == st;
                menu = menu.child(
                    div()
                        .id(SharedString::from(format!("stage-style-{}", st.label())))
                        .h(px(36.0))
                        .px(px(10.0))
                        .rounded(px(9.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .bg(RgbaColor::WHITE
                            .with_alpha(if selected { 0.12 } else { 0.0 })
                            .to_hsla())
                        .hover(|s| s.bg(RgbaColor::WHITE.with_alpha(0.10).to_hsla()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.stage_style = st;
                            this.stage_style_open = false;
                            this.emit_action(StageAction::SetStageStyle(st), window, cx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(RgbaColor::WHITE.to_hsla())
                                        .child(st.label()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(RgbaColor::WHITE.with_alpha(0.45).to_hsla())
                                        .child(st.hint()),
                                ),
                        )
                        .children(selected.then(|| {
                            div()
                                .text_size(px(12.0))
                                .text_color(RgbaColor::WHITE.to_hsla())
                                .child("✓")
                        })),
                );
            }

            let sparks = self.stage_sparks;
            menu = menu
                .child(
                    div()
                        .h(px(1.0))
                        .mx(px(10.0))
                        .my(px(4.0))
                        .bg(RgbaColor::WHITE.with_alpha(0.10).to_hsla()),
                )
                .child(
                    div()
                        .id("stage-sparks-toggle")
                        .h(px(36.0))
                        .px(px(10.0))
                        .rounded(px(9.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .hover(|s| s.bg(RgbaColor::WHITE.with_alpha(0.10).to_hsla()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let next = !sparks;
                            this.stage_sparks = next;
                            this.emit_action(StageAction::SetStageSparks(next), window, cx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(RgbaColor::WHITE.to_hsla())
                                .child("火花"),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(
                                    RgbaColor::WHITE
                                        .with_alpha(if sparks { 1.0 } else { 0.4 })
                                        .to_hsla(),
                                )
                                .child(if sparks { "开" } else { "关" }),
                        ),
                );

            return Some(menu.into_any_element());
        }

        None
    }

    fn render_now_playing_body(
        &self,
        win_w: f32,
        win_h: f32,
        accent: RgbaColor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cover_size = ((win_w * 0.36).min(440.0).min(win_h - 436.0)).max(120.0);
        let side = cover_size.max(280.0);
        let pad_x = ((win_w - 1280.0) * 0.5).max(72.0);
        let radius =
            self.transition
                .cover_radius(16.0, cover_size, win_w, win_h, self.reduce_motion);

        let track = self.playback.current.as_ref();
        let title = track.map_or_else(String::new, |t| t.name.clone());
        let artist = track.map_or_else(String::new, Track::artist_names);
        let track_id = track.map_or(0, |t| t.id);

        let progress_frac = if self.playback.duration_ms > 0 {
            (self.playback.position_ms as f32 / self.playback.duration_ms as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let duration_ms = self.playback.duration_ms;

        let cover_el = div()
            .id("np-cover")
            .w(px(cover_size))
            .h(px(cover_size))
            .rounded(px(radius))
            .overflow_hidden()
            .bg(RgbaColor::WHITE.with_alpha(0.08).to_hsla())
            .cursor_grab()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.cover.hovered = *hovered;
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.cover.on_drag_start();
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    if let Some(dir) = this.cover.on_drag_end(cover_size) {
                        if dir > 0 {
                            this.emit_action(StageAction::Next, window, cx);
                        } else {
                            this.emit_action(StageAction::Prev, window, cx);
                        }
                    }
                    cx.notify();
                }),
            )
            .children(
                self.cover
                    .image
                    .as_ref()
                    .map(|c| img(Arc::clone(c)).size_full().object_fit(ObjectFit::Cover)),
            );

        let quality_text = self.playback.stream.as_ref().and_then(|st| {
            if !is_lossless_level(&st.level) {
                None
            } else if st.level == "hires" {
                Some("Hi-Res")
            } else {
                Some("无损")
            }
        });

        let left_col = div()
            .w(px(side))
            .flex()
            .flex_col()
            .justify_center()
            .pb(px(32.0))
            .child(cover_el)
            .child(
                div()
                    .mt(px(32.0))
                    .mb(px(16.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .children((!self.playback.radio.is_empty()).then(|| {
                                div()
                                    .id("np-radio-chip")
                                    .px(px(8.0))
                                    .py(px(2.0))
                                    .rounded_full()
                                    .bg(RgbaColor::WHITE.with_alpha(0.12).to_hsla())
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(RgbaColor::WHITE.with_alpha(0.8).to_hsla())
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.emit_action(StageAction::ExitRadio, window, cx);
                                    }))
                                    .child(SharedString::from(format!("{} ×", self.playback.radio)))
                            }))
                            .child(
                                div()
                                    .text_size(px(22.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(RgbaColor::WHITE.to_hsla())
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .text_color(RgbaColor::WHITE.with_alpha(0.6).to_hsla())
                                    .child(SharedString::from(artist)),
                            ),
                    )
                    .child(
                        div()
                            .id("np-like-btn")
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|s| s.bg(RgbaColor::WHITE.with_alpha(0.12).to_hsla()))
                            .text_size(px(18.0))
                            .text_color(if self.liked {
                                accent.to_hsla()
                            } else {
                                RgbaColor::WHITE.with_alpha(0.7).to_hsla()
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.emit_action(StageAction::ToggleLike(track_id), window, cx);
                            }))
                            .child(if self.liked { "♥" } else { "♡" }),
                    ),
            )
            .child(
                div()
                    .id("np-scrubber")
                    .w_full()
                    .h(px(16.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                            let target = (f32::from(ev.position.x) - pad_x).clamp(0.0, side);
                            let frac = (target / side.max(1.0)).clamp(0.0, 1.0);
                            let seek_ms = (duration_ms as f32 * frac) as u64;
                            this.emit_action(StageAction::SeekMs(seek_ms), window, cx);
                        }),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(4.0))
                            .rounded_full()
                            .bg(RgbaColor::WHITE.with_alpha(0.18).to_hsla())
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(progress_frac))
                                    .bg(RgbaColor::WHITE.with_alpha(0.9).to_hsla()),
                            ),
                    ),
            )
            .child(
                div()
                    .h(px(18.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.0))
                    .text_color(RgbaColor::WHITE.with_alpha(0.5).to_hsla())
                    .child(format_clock(self.playback.position_ms))
                    .children(quality_text.map(|q| {
                        div()
                            .px(px(7.0))
                            .py(px(1.0))
                            .rounded_full()
                            .bg(RgbaColor::WHITE.with_alpha(0.08).to_hsla())
                            .text_size(px(9.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(RgbaColor::WHITE.with_alpha(0.62).to_hsla())
                            .child(q)
                    }))
                    .child(if self.playback.loading {
                        "正在缓冲…".to_string()
                    } else {
                        format!(
                            "-{}",
                            format_clock(
                                self.playback
                                    .duration_ms
                                    .saturating_sub(self.playback.position_ms),
                            )
                        )
                    }),
            )
            .child(self.render_transport(28.0, cx));

        let right_pane = self.render_right_pane(window, cx);

        div()
            .flex_1()
            .size_full()
            .px(px(pad_x))
            .flex()
            .flex_row()
            .items_stretch()
            .gap(px(72.0))
            .child(left_col)
            .child(div().flex_1().min_w_0().flex().flex_col().child(right_pane))
    }

    fn render_right_pane(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.pane {
            StagePane::Lyrics => {
                let entity_seek = cx.entity().clone();
                let entity_follow = cx.entity().clone();
                let entity_scroll = cx.entity().clone();

                render_lyrics_pane(
                    &self.lyrics_state,
                    &self.lyric_snapshot,
                    &self.lines,
                    self.lyrics_font_size as f32,
                    move |ms, window, cx| {
                        entity_seek.update(cx, |this, cx| {
                            this.lyrics_state
                                .follow_current(this.lyric_snapshot.active_line_index);
                            this.emit_action(StageAction::SeekMs(ms), window, cx);
                            cx.notify();
                        });
                    },
                    move |_, cx| {
                        entity_follow.update(cx, |this, cx| {
                            this.lyrics_state
                                .follow_current(this.lyric_snapshot.active_line_index);
                            cx.notify();
                        });
                    },
                    move |_, cx| {
                        entity_scroll.update(cx, |this, cx| {
                            this.lyrics_state
                                .on_manual_scroll(this.lyric_snapshot.active_line_index);
                            cx.notify();
                        });
                    },
                )
                .into_any_element()
            }
            StagePane::Queue => {
                if let Some(builder) = &self.slots.queue_pane {
                    builder(window, cx)
                } else {
                    self.render_fallback_queue()
                }
            }
            StagePane::Wall => {
                if let Some(builder) = &self.slots.wall_pane {
                    builder(window, cx)
                } else {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(RgbaColor::WHITE.with_alpha(0.5).to_hsla())
                        .child("选歌")
                        .into_any_element()
                }
            }
            StagePane::Comments => {
                if let Some(builder) = &self.slots.comments_pane {
                    builder(window, cx)
                } else {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(RgbaColor::WHITE.with_alpha(0.5).to_hsla())
                        .child("评论")
                        .into_any_element()
                }
            }
            StagePane::Stage => unreachable!("handled by stage pane branch"),
        }
    }

    fn render_fallback_queue(&self) -> AnyElement {
        let mut col = div().flex_1().flex().flex_col().gap(px(4.0)).py(px(8.0));
        for &ix in &self.playback.order {
            if let Some(tr) = self.playback.queue.get(ix) {
                let is_cur = self.playback.at == Some(ix);
                col = col.child(
                    div()
                        .h(px(48.0))
                        .px(px(10.0))
                        .rounded(px(10.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .bg(RgbaColor::WHITE
                            .with_alpha(if is_cur { 0.14 } else { 0.0 })
                            .to_hsla())
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(if is_cur {
                                    FontWeight::BOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(RgbaColor::WHITE.to_hsla())
                                .child(SharedString::from(tr.name.clone())),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(RgbaColor::WHITE.with_alpha(0.5).to_hsla())
                                .child(format_clock(tr.duration_ms.max(0) as u64)),
                        ),
                );
            }
        }
        col.into_any_element()
    }

    fn render_transport(&self, size: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let playing = self.playback.playing;
        div()
            .my(px(14.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(22.0))
            .child(
                div()
                    .id("np-prev-btn")
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded_full()
                    .cursor_pointer()
                    .hover(|s| s.bg(RgbaColor::WHITE.with_alpha(0.12).to_hsla()))
                    .text_size(px(size * 0.7))
                    .text_color(RgbaColor::WHITE.with_alpha(0.86).to_hsla())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.emit_action(StageAction::Prev, window, cx);
                    }))
                    .child("⏮"),
            )
            .child(with_test_selector(
                div()
                    .id("np-play-btn")
                    .w(px(size * 1.6))
                    .h(px(size * 1.6))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(RgbaColor::WHITE.with_alpha(0.14).to_hsla())
                    .hover(|s| s.bg(RgbaColor::WHITE.with_alpha(0.22).to_hsla()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(size * 0.85))
                    .text_color(RgbaColor::WHITE.to_hsla())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.emit_action(StageAction::TogglePlay, window, cx);
                    }))
                    .child(if playing { "⏸" } else { "▶" }),
                "np-play-btn",
            ))
            .child(
                div()
                    .id("np-next-btn")
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded_full()
                    .cursor_pointer()
                    .hover(|s| s.bg(RgbaColor::WHITE.with_alpha(0.12).to_hsla()))
                    .text_size(px(size * 0.7))
                    .text_color(RgbaColor::WHITE.with_alpha(0.86).to_hsla())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.emit_action(StageAction::Next, window, cx);
                    }))
                    .child("⏭"),
            )
    }

    fn render_stage_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let track = self.playback.current.as_ref();
        let title = track.map_or_else(String::new, |t| t.name.clone());
        let artist = track.map_or_else(String::new, Track::artist_names);
        div()
            .px(px(48.0))
            .pb(px(28.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(14.0))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .children(self.cover.image.as_ref().map(|c| {
                        div()
                            .w(px(44.0))
                            .h(px(44.0))
                            .rounded(px(8.0))
                            .overflow_hidden()
                            .child(img(Arc::clone(c)).size_full().object_fit(ObjectFit::Cover))
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(RgbaColor::WHITE.to_hsla())
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(RgbaColor::WHITE.with_alpha(0.55).to_hsla())
                                    .child(SharedString::from(artist)),
                            ),
                    ),
            )
            .child(self.render_transport(22.0, cx))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_end()
                    .text_size(px(11.5))
                    .text_color(RgbaColor::WHITE.with_alpha(0.5).to_hsla())
                    .child(format!(
                        "{} / {}",
                        format_clock(self.playback.position_ms),
                        format_clock(self.playback.duration_ms),
                    )),
            )
    }
}

impl Render for StageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.window_hidden || !self.transition.is_visible() || self.playback.current.is_none() {
            self.flush_dropped_images(window, cx);
            return div().into_any_element();
        }

        let now = Instant::now();
        let viewport = window.viewport_size();
        let scale = window.scale_factor();
        let win_w = f32::from(viewport.width).max(1.0);
        let win_h = f32::from(viewport.height).max(1.0);

        let trans_anim = self.transition.step(now, self.reduce_motion);
        self.quiet_hover
            .set_popover_open(self.lyrics_size_open || self.stage_style_open);
        let hover_anim = self.quiet_hover.step(now, self.reduce_motion);
        let cover_anim = self.cover.step(
            now,
            self.playback.playing,
            self.transition.is_at_rest(),
            self.reduce_motion,
        );

        let bloom_opacity = if self.reduce_motion {
            self.transition.progress()
        } else {
            smoothstep(0.05, 0.55, self.transition.progress())
        };

        let backdrop_status = self.backdrop.update_frame(
            now,
            win_w,
            win_h,
            scale,
            self.playback.playing,
            self.playback.bass_energy,
        );
        self.flush_dropped_images(window, cx);

        let backdrop_anim = backdrop_status
            .as_ref()
            .is_ok_and(|s| s.animating || s.fading);
        if trans_anim || hover_anim || cover_anim || backdrop_anim {
            window.request_animation_frame();
        }

        let layers = self.backdrop.paint_layers(now, bloom_opacity);
        let accent = self.backdrop.tint().mix(RgbaColor::WHITE, 0.45);
        let card = self.transition.card_rect(win_w, win_h, self.reduce_motion);
        let radius = if self.reduce_motion {
            0.0
        } else {
            8.0 * (1.0 - self.transition.progress())
                + 28.0 * (self.transition.shift_y() / 120.0).clamp(0.0, 1.0)
        };

        let body: AnyElement = if self.pane == StagePane::Stage {
            div()
                .flex_1()
                .size_full()
                .flex()
                .flex_col()
                .child(render_stage_visualizer(
                    &self.lyric_snapshot,
                    &self.lines,
                    self.stage_style,
                    self.stage_sparks,
                    accent,
                    win_w,
                    win_h,
                ))
                .child(self.render_stage_bar(cx))
                .into_any_element()
        } else {
            self.render_now_playing_body(win_w, win_h, accent, window, cx)
                .into_any_element()
        };

        div()
            .id("now-playing-layer")
            .absolute()
            .inset_0()
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                this.quiet_hover.set_pointer_inside(*inside);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui::MouseDownEvent, _, _| {
                    this.transition
                        .on_pointer_press(f32::from(ev.position.y), Instant::now());
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                if this.transition.is_held() {
                    this.transition.on_pointer_move(
                        f32::from(ev.position.y),
                        win_h,
                        Instant::now(),
                        this.reduce_motion,
                    );
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    if this.transition.is_held()
                        && this.transition.on_pointer_release(win_h, Instant::now())
                    {
                        this.emit_action(StageAction::Close, window, cx);
                    }
                    cx.notify();
                }),
            )
            .child(
                div()
                    .absolute()
                    .left(px(card.x))
                    .top(px(card.y + self.transition.shift_y()))
                    .w(px(card.w))
                    .h(px(card.h))
                    .rounded(px(radius))
                    .overflow_hidden()
                    .bg(radix::SAGE_DARK_1
                        .with_alpha(if self.reduce_motion {
                            1.0
                        } else {
                            smoothstep(0.0, 0.35, self.transition.progress())
                        })
                        .to_hsla())
                    .child(render_backdrop_layers(layers))
                    .child(
                        div()
                            .relative()
                            .size_full()
                            .pt(px(52.0))
                            .flex()
                            .flex_col()
                            .child(body),
                    )
                    .child(self.render_header(self.quiet_hover.alpha(), cx))
                    .children(self.render_popovers(cx)),
            )
            .into_any_element()
    }
}

fn with_test_selector(
    el: gpui::Stateful<gpui::Div>,
    #[allow(unused_variables)] name: &'static str,
) -> gpui::Stateful<gpui::Div> {
    #[cfg(test)]
    {
        el.debug_selector(|| name.to_string())
    }
    #[cfg(not(test))]
    {
        el
    }
}

fn format_clock(ms: u64) -> String {
    let total_secs = ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}:{secs:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Entity, Modifiers, TestAppContext};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct DummyModel {
        playing: bool,
    }

    struct HostView {
        stage: Entity<StageView>,
        model: Entity<DummyModel>,
        _obs: gpui::Subscription,
    }

    impl HostView {
        fn new(cx: &mut Context<Self>) -> Self {
            let model = cx.new(|_| DummyModel { playing: false });
            let stage = cx.new(StageView::new);
            let obs = cx.observe(&model, |this, model, cx| {
                let playing = model.read(cx).playing;
                this.stage.update(cx, |s, cx| {
                    s.set_playback(
                        &PlaybackSnapshot {
                            current: Some(Track {
                                id: 1,
                                name: "Song".into(),
                                duration_ms: 120_000,
                                ..Default::default()
                            }),
                            playing,
                            ..Default::default()
                        },
                        cx,
                    );
                });
            });
            let model_cb = model.clone();
            let stage_cb = stage.clone();
            stage.update(cx, |s, cx| {
                s.set_playback(
                    &PlaybackSnapshot {
                        current: Some(Track {
                            id: 1,
                            name: "Song".into(),
                            duration_ms: 120_000,
                            ..Default::default()
                        }),
                        playing: false,
                        ..Default::default()
                    },
                    cx,
                );
                s.transition.snap(true);
                s.set_on_action(move |action, _, cx| {
                    // Simulate LiltRootView updating both model (triggering cx.observe -> stage.update)
                    // and stage directly inside on_action.
                    match action {
                        StageAction::TogglePlay => {
                            model_cb.update(cx, |m, cx| {
                                m.playing = !m.playing;
                                cx.notify();
                            });
                        }
                        StageAction::Close => {
                            stage_cb.update(cx, |st, cx| st.set_open(false, cx));
                        }
                        _ => {}
                    }
                });
            });
            Self {
                stage,
                model,
                _obs: obs,
            }
        }
    }

    impl Render for HostView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.stage.clone())
        }
    }

    #[gpui::test]
    fn stage_action_does_not_reentrantly_double_lease_stage_view(cx: &mut TestAppContext) {
        let (host, visual_cx) = cx.add_window_view(|_, cx| HostView::new(cx));
        let action_hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&action_hits);

        let stage = host.read_with(visual_cx, |h, _| h.stage.clone());
        let model = host.read_with(visual_cx, |h, _| h.model.clone());
        let stage_for_cb = stage.clone();
        let model_for_cb = model.clone();
        stage.update(visual_cx, |s, cx| {
            s.quiet_hover.set_pointer_inside(true);
            s.quiet_hover.step(Instant::now(), true);
            s.set_on_action(move |action, _, cx| {
                hits_clone.fetch_add(1, Ordering::SeqCst);
                match action {
                    StageAction::TogglePlay => {
                        model_for_cb.update(cx, |m, cx| {
                            m.playing = !m.playing;
                            cx.notify();
                        });
                    }
                    StageAction::Close => {
                        stage_for_cb.update(cx, |st, cx| st.set_open(false, cx));
                    }
                    _ => {}
                }
            });
            cx.notify();
        });
        visual_cx.run_until_parked();

        let play_center = visual_cx
            .debug_bounds("np-play-btn")
            .expect("np-play-btn rendered")
            .center();
        visual_cx.simulate_click(play_center, Modifiers::none());
        visual_cx.run_until_parked();

        assert_eq!(action_hits.load(Ordering::SeqCst), 1);
        model.read_with(visual_cx, |m, _| assert!(m.playing));

        let collapse_center = visual_cx
            .debug_bounds("np-collapse-btn")
            .expect("np-collapse-btn rendered")
            .center();
        visual_cx.simulate_click(collapse_center, Modifiers::none());
        visual_cx.run_until_parked();

        assert_eq!(action_hits.load(Ordering::SeqCst), 2);
        stage.read_with(visual_cx, |s, _| {
            assert!(
                !s.is_open(),
                "StageView should close via deferred on_action"
            );
        });
    }
}
