use std::ops::Range;

use gpui::{
    div, prelude::*, px, ElementId, FontWeight, HighlightStyle, IntoElement, ScrollEvent,
    ScrollHandle, SharedString, StyledText, Window,
};
use lilt_core::{LyricFrameSnapshot, LyricLine};
use lilt_lyrics::{stage_line_opacity, word_progress};

use crate::color::RgbaColor;

pub const LYRICS_FONT_SIZE_DEFAULT: f32 = 30.0;
pub const LYRICS_FONT_SIZE_MIN: f32 = 18.0;
pub const LYRICS_FONT_SIZE_MAX: f32 = 60.0;

pub fn clamp_lyrics_font_size(size: f64) -> f32 {
    if size <= 0.0 || !size.is_finite() {
        LYRICS_FONT_SIZE_DEFAULT
    } else {
        (size as f32).clamp(LYRICS_FONT_SIZE_MIN, LYRICS_FONT_SIZE_MAX)
    }
}

pub fn lyric_row_padding(font_size: f32) -> f32 {
    (font_size * 0.25).max(6.0)
}

/// Opacity by distance from the active line (`lilt_lyrics::stage_line_opacity`).
pub fn lyric_line_opacity(index: usize, active: Option<usize>) -> f32 {
    stage_line_opacity(index, active)
}

/// Computes stable text + byte-range highlights for word-by-word progress tinting
/// without changing the underlying line text or layout metrics.
pub fn build_line_word_highlights(
    line: &LyricLine,
    pos_ms: u64,
    is_active: bool,
    base_color: RgbaColor,
) -> (SharedString, Vec<(Range<usize>, HighlightStyle)>) {
    if !line.timed || line.words.is_empty() {
        return (SharedString::from(line.text.clone()), Vec::new());
    }

    let mut full = String::new();
    let mut highlights = Vec::with_capacity(line.words.len());
    for word in &line.words {
        let start = full.len();
        full.push_str(&word.text);
        let end = full.len();
        if is_active && end > start {
            let p = word_progress(word, pos_ms);
            let alpha = 0.38 + 0.62 * p;
            highlights.push((
                start..end,
                HighlightStyle {
                    color: Some(base_color.with_alpha(alpha).to_hsla()),
                    ..Default::default()
                },
            ));
        }
    }
    (SharedString::from(full), highlights)
}

/// Tracks lyrics auto-follow, manual browse mode, and scroll handle state.
pub struct LyricsPaneState {
    pub track_id: i64,
    pub scroll_handle: ScrollHandle,
    pub manual_browse: bool,
    pub last_followed_index: Option<usize>,
    pub resume_follow_pending: bool,
    pub active_above_viewport: bool,
}

impl Default for LyricsPaneState {
    fn default() -> Self {
        Self::new()
    }
}

impl LyricsPaneState {
    pub fn new() -> Self {
        Self {
            track_id: 0,
            scroll_handle: ScrollHandle::new(),
            manual_browse: false,
            last_followed_index: None,
            resume_follow_pending: false,
            active_above_viewport: false,
        }
    }

    pub fn on_track_change(&mut self, track_id: i64) {
        if self.track_id != track_id {
            self.track_id = track_id;
            self.scroll_handle = ScrollHandle::new();
            self.manual_browse = false;
            self.last_followed_index = None;
            self.resume_follow_pending = false;
            self.active_above_viewport = false;
        }
    }

    pub fn on_manual_scroll(&mut self, active_index: Option<usize>) {
        self.manual_browse = true;
        if let Some(active) = active_index {
            let (top_ix, _) = self.scroll_handle.logical_scroll_top();
            self.active_above_viewport = active < top_ix;
        }
    }

    pub fn follow_current(&mut self, active_index: Option<usize>) {
        self.manual_browse = false;
        self.last_followed_index = None;
        self.resume_follow_pending = true;
        if let Some(ix) = active_index {
            self.scroll_handle.scroll_to_item(ix);
            self.last_followed_index = Some(ix);
        }
    }

    pub fn sync_follow(&mut self, active_index: Option<usize>) {
        if self.manual_browse {
            if let Some(active) = active_index {
                let (top_ix, _) = self.scroll_handle.logical_scroll_top();
                self.active_above_viewport = active < top_ix;
            }
            return;
        }
        if let Some(ix) = active_index {
            if self.resume_follow_pending || self.last_followed_index != Some(ix) {
                self.resume_follow_pending = false;
                self.last_followed_index = Some(ix);
                self.scroll_handle.scroll_to_item(ix);
            }
        }
    }

    /// Remembers whether following should resume after window restoration (`suspendMainWindow`).
    pub fn on_window_hidden(&mut self) {
        if !self.manual_browse {
            self.resume_follow_pending = true;
        }
    }
}

/// Renders the synchronized word-by-word lyrics pane (`lyricsPaneIn` in `ui_nowplaying.go`).
pub fn render_lyrics_pane<F, G, H>(
    state: &LyricsPaneState,
    snapshot: &LyricFrameSnapshot,
    lines: &[LyricLine],
    font_size: f32,
    on_seek: F,
    on_follow_click: G,
    on_manual_scroll: H,
) -> impl IntoElement
where
    F: Fn(u64, &mut Window, &mut gpui::App) + Clone + 'static,
    G: Fn(&mut Window, &mut gpui::App) + Clone + 'static,
    H: Fn(&mut Window, &mut gpui::App) + Clone + 'static,
{
    if lines.is_empty() {
        return div()
            .flex_1()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(if !snapshot.lyrics_loaded {
                div()
                    .text_size(px(20.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(RgbaColor::WHITE.with_alpha(0.35).to_hsla())
                    .child("正在加载歌词…")
            } else {
                div()
                    .text_size(px(24.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(RgbaColor::WHITE.with_alpha(0.4).to_hsla())
                    .child("纯音乐，请欣赏")
            })
            .into_any_element();
    }

    let active_ix = snapshot.active_line_index;
    let row_pad = lyric_row_padding(font_size);
    let trans_size = 17.0 * font_size / LYRICS_FONT_SIZE_DEFAULT;
    let gap = (font_size * 0.14).max(3.0);

    let mut list = div()
        .id("np-lyrics-scroll")
        .flex_1()
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&state.scroll_handle)
        .on_scroll(move |ev: &ScrollEvent, window, cx| {
            let delta = ev.delta.pixel_delta(px(16.0));
            if f32::from(delta.y).abs() > 0.1 {
                on_manual_scroll(window, cx);
            }
        })
        .flex()
        .flex_col()
        .gap(px(4.0))
        .pt(px(36.0))
        .pb(px(220.0))
        .pr(px(8.0));

    for (i, line) in lines.iter().enumerate() {
        let is_active = active_ix == Some(i);
        let opacity = lyric_line_opacity(i, active_ix);
        let (text, highlights) =
            build_line_word_highlights(line, snapshot.position_ms, is_active, RgbaColor::WHITE);

        let styled = if highlights.is_empty() {
            StyledText::new(text)
        } else {
            StyledText::new(text).with_highlights(highlights)
        };

        let seek_ms = line.at_ms;
        let seek_cb = on_seek.clone();
        let line_id = ElementId::Name(SharedString::from(format!("lyric-line-{i}")));

        let mut row = div()
            .id(line_id)
            .w_full()
            .py(px(row_pad))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(gap))
            .opacity(opacity)
            .cursor_pointer()
            .hover(|s| s.opacity(opacity.max(0.76)))
            .on_click(move |_, window, cx| seek_cb(seek_ms, window, cx))
            .child(
                div()
                    .w_full()
                    .text_size(px(font_size))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .line_height(px(font_size * 1.25))
                    .text_color(RgbaColor::WHITE.to_hsla())
                    .child(styled),
            );

        if !line.translation.is_empty() {
            row = row.child(
                div()
                    .w_full()
                    .text_size(px(trans_size))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(RgbaColor::WHITE.with_alpha(0.7).to_hsla())
                    .child(SharedString::from(line.translation.clone())),
            );
        }

        list = list.child(row);
    }

    let mut frame = div().relative().flex_1().size_full().child(list);

    if state.manual_browse {
        let follow_cb = on_follow_click.clone();
        frame = frame.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(14.0))
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("lyrics-follow-pill")
                        .h(px(34.0))
                        .px(px(14.0))
                        .rounded_full()
                        .bg(RgbaColor::WHITE.with_alpha(0.16).to_hsla())
                        .border_1()
                        .border_color(RgbaColor::WHITE.with_alpha(0.24).to_hsla())
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(RgbaColor::WHITE.with_alpha(0.24).to_hsla()))
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(RgbaColor::WHITE.with_alpha(0.92).to_hsla())
                        .on_click(move |_, window, cx| follow_cb(window, cx))
                        .child(if state.active_above_viewport {
                            "↑ 回到当前"
                        } else {
                            "↓ 回到当前"
                        }),
                ),
        );
    }

    frame.into_any_element()
}
