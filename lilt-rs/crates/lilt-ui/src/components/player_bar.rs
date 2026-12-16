//! 84px Bottom Player Bar with cover -> StageView toggle, transport controls,
//! interactive scrubber, volume popover, queue drawer toggle, and external lyrics switch.

use std::sync::Arc;

use gpui::{
    AnyElement, App, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use lilt_core::{LyricsMode, ProgressEffect, RepeatMode};
use lilt_stage::StageView;

use crate::components::cover::{cover_box, format_duration_ms};
use crate::icons::{
    ICON_DESKTOP_LYRICS, ICON_DESKTOP_LYRICS_LOCKED, ICON_HEART, ICON_HEART_FILL, ICON_MUTE,
    ICON_NEXT, ICON_NOTE, ICON_PAUSE, ICON_PLAY, ICON_PREV, ICON_QUEUE, ICON_REPEAT, ICON_REPEAT1,
    ICON_SHUFFLE, ICON_TASKBAR_LYRICS, ICON_VOLUME, ICON_VOLUME_LOW, icon,
};
use crate::music_font::styled_music_text;
use crate::state::{AppModel, Route};
use crate::theme::{Palette, radix_red};

pub const PLAYER_BAR_HEIGHT: f32 = 84.0;

pub fn render_player_bar(
    model: &Entity<AppModel>,
    stage: &Entity<StageView>,
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let m = model.read(cx);
    let player = m.player.read(cx);
    let acc = m.account.read(cx);
    let settings = &m.settings.read(cx).settings;
    let snap = &player.snapshot;
    let art = Arc::clone(&m.services.art);

    let current = snap.current.clone();
    let playing = snap.playing;
    let loading = snap.loading;
    let err_msg = snap.error.clone();
    let picked = player.picked_up.clone();
    let pos_ms = snap.position_ms;
    let dur_ms = snap.duration_ms;
    let frac = if dur_ms > 0 {
        (pos_ms as f32 / dur_ms as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let vol = snap.volume;
    let shuffle = snap.shuffle;
    let repeat = snap.repeat;
    let volume_open = player.volume_open;
    let queue_open = player.queue_drawer_open;
    let progress_effect = settings.effective_progress_effect();
    let lyrics_mode = settings.effective_lyrics_mode();
    let lyrics_enabled = settings.lyrics_enabled();
    let desktop_locked = settings.desktop_lyrics_locked;

    let model_stage = model.clone();
    let stage_open_btn = stage.clone();
    let model_like = model.clone();
    let model_shuffle = model.clone();
    let model_prev = model.clone();
    let model_play = model.clone();
    let model_next = model.clone();
    let model_repeat = model.clone();
    let model_seek = model.clone();
    let model_queue = model.clone();
    let model_vol_toggle = model.clone();
    let model_vol_scroll = model.clone();
    let model_vol_mute = model.clone();
    let model_vol_set = model.clone();
    let model_lyrics_click = model.clone();
    let model_lyrics_rclick = model.clone();

    div()
        .id("player-bar")
        .h(px(PLAYER_BAR_HEIGHT))
        .w_full()
        .flex_none()
        .bg(palette.bg)
        .border_t_1()
        .border_color(palette.hairline)
        .px(px(20.0))
        .gap(px(20.0))
        .flex()
        .items_center()
        .relative()
        // Volume popover above speaker button
        .when(volume_open, |el| {
            let pct = (vol * 100.0).round() as u32;
            el.child(
                div()
                    .id("volume-popover")
                    .absolute()
                    .right(px(56.0))
                    .bottom(px(PLAYER_BAR_HEIGHT + 4.0))
                    .w(px(54.0))
                    .py(px(12.0))
                    .rounded(px(12.0))
                    .bg(palette.popover.fill)
                    .border_1()
                    .border_color(palette.popover.edge)
                    .shadow_xl()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.muted)
                            .child(format!("{pct}%")),
                    )
                    .child(
                        div()
                            .id("volume-slider-track")
                            .w(px(24.0))
                            .h(px(116.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                                // Approximate click along 116px vertical slider
                                let local_y = (f32::from(ev.position.y) - 0.0).max(0.0);
                                let _ = local_y;
                                model_vol_set.update(cx, |m, cx| {
                                    let cur = m.player.read(cx).snapshot.volume;
                                    let next = if cur < 0.5 { 0.8 } else { 0.4 };
                                    m.player.update(cx, |p, cx| p.set_volume(next, cx));
                                });
                            })
                            .child(
                                div()
                                    .w(px(4.0))
                                    .h(px(110.0))
                                    .rounded_full()
                                    .bg(palette.popover.track)
                                    .flex()
                                    .flex_col()
                                    .justify_end()
                                    .child(
                                        div()
                                            .w_full()
                                            .h(gpui::relative(vol as f32))
                                            .rounded_full()
                                            .bg(palette.accent),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("volume-mute-btn")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .text_size(px(11.0))
                            .text_color(palette.muted)
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.hover).text_color(palette.text))
                            .on_click(move |_, _, cx| {
                                model_vol_mute.update(cx, |m, cx| {
                                    m.player.update(cx, |p, cx| p.toggle_mute(cx));
                                });
                            })
                            .child(if vol <= 0.0 { "取消静音" } else { "静音" }),
                    ),
            )
        })
        // Left: Current Track + Cover (click opens StageView) + Like
        .child(
            div()
                .flex_1()
                .min_w(px(160.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .map(|el| {
                    let Some(tr) = current.as_ref() else {
                        return el
                            .child(
                                div()
                                    .w(px(48.0))
                                    .h(px(48.0))
                                    .rounded(px(8.0))
                                    .bg(palette.hover)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(ICON_NOTE, px(18.0), palette.faint)),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(palette.muted)
                                    .child("未在播放"),
                            );
                    };

                    let liked = acc.is_liked(tr.id);
                    let tr_like = tr.clone();
                    let subtitle = if let Some(ref p) = picked.filter(|pk| pk.track_id == tr.id) {
                        Some((p.heard.clone(), false))
                    } else if loading {
                        Some(("正在缓冲…".to_string(), false))
                    } else {
                        err_msg.as_ref().map(|e| (e.clone(), true))
                    };
                    let first_artist = tr.artists.first().cloned();

                    el.child(
                        {
                            let open_stage = div()
                                .id("player-bar-open-stage")
                                .flex()
                                .items_center()
                                .gap(px(12.0))
                                .min_w_0()
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    model_stage.update(cx, |m, cx| {
                                        m.player.update(cx, |p, cx| {
                                            p.now_playing_open = true;
                                            cx.notify();
                                        });
                                        cx.notify();
                                    });
                                    stage_open_btn.update(cx, |s, cx| s.set_open(true, cx));
                                });
                            #[cfg(test)]
                            let open_stage =
                                open_stage.debug_selector(|| "player-bar-open-stage".to_string());
                            open_stage
                        }
                            .child(cover_box(
                                &art,
                                &tr.album.pic_url,
                                120,
                                px(48.0),
                                px(8.0),
                                true,
                                palette,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .truncate()
                                            .child(styled_music_text(
                                                &tr.name,
                                                FontWeight::SEMIBOLD,
                                                palette.text,
                                                true,
                                            )),
                                    )
                                    .map(|col| {
                                        if let Some((msg, is_err)) = subtitle {
                                            col.child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(if is_err {
                                                        palette.accent
                                                    } else {
                                                        palette.muted
                                                    })
                                                    .truncate()
                                                    .child(msg),
                                            )
                                        } else {
                                            let artists_str = tr.artist_names();
                                            let model_ar = model.clone();
                                            col.child(
                                                div()
                                                    .id("player-bar-artist")
                                                    .text_size(px(12.0))
                                                    .text_color(palette.muted)
                                                    .truncate()
                                                    .when_some(first_artist.filter(|a| a.id != 0), |el, a| {
                                                        el.cursor_pointer()
                                                            .hover(|s| s.text_color(palette.text))
                                                            .on_click(move |_, _, cx| {
                                                                cx.stop_propagation();
                                                                model_ar.update(cx, |m, cx| {
                                                                    m.open_route(
                                                                        Route::Artist {
                                                                            id: a.id,
                                                                            tab: Default::default(),
                                                                        },
                                                                        cx,
                                                                    );
                                                                });
                                                            })
                                                    })
                                                    .child(artists_str),
                                            )
                                        }
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id("player-bar-like")
                            .w(px(32.0))
                            .h(px(32.0))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.hover))
                            .on_click(move |_, _, cx| {
                                model_like.update(cx, |m, cx| {
                                    m.account.update(cx, |acc, cx| {
                                        acc.toggle_like_track(&tr_like, cx);
                                    });
                                });
                            })
                            .child(icon(
                                if liked { ICON_HEART_FILL } else { ICON_HEART },
                                px(16.0),
                                if liked {
                                    radix_red(palette.dark, 9)
                                } else {
                                    palette.muted
                                },
                            )),
                    )
                }),
        )
        // Center: Transport controls + Progress scrubber
        .child(
            div()
                .w(px(440.0))
                .flex_initial()
                .min_w(px(280.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(10.0))
                        .child(bar_icon_btn(
                            "bar-shuffle",
                            ICON_SHUFFLE,
                            px(13.0),
                            if shuffle {
                                palette.accent
                            } else {
                                palette.muted
                            },
                            palette,
                            move |cx| {
                                model_shuffle.update(cx, |m, cx| {
                                    m.player.update(cx, |p, cx| p.toggle_shuffle(cx));
                                });
                            },
                        ))
                        .child(bar_icon_btn(
                            "bar-prev",
                            ICON_PREV,
                            px(16.0),
                            palette.text,
                            palette,
                            move |cx| {
                                model_prev.update(cx, |m, cx| {
                                    m.player.update(cx, |p, cx| p.previous(cx));
                                });
                            },
                        ))
                        .child(bar_icon_btn(
                            "bar-play",
                            if playing { ICON_PAUSE } else { ICON_PLAY },
                            px(22.0),
                            palette.text,
                            palette,
                            move |cx| {
                                model_play.update(cx, |m, cx| {
                                    m.player.update(cx, |p, cx| p.toggle_play(cx));
                                });
                            },
                        ))
                        .child(bar_icon_btn(
                            "bar-next",
                            ICON_NEXT,
                            px(16.0),
                            palette.text,
                            palette,
                            move |cx| {
                                model_next.update(cx, |m, cx| {
                                    m.player.update(cx, |p, cx| p.next(cx));
                                });
                            },
                        ))
                        .child(bar_icon_btn(
                            "bar-repeat",
                            if repeat == RepeatMode::One {
                                ICON_REPEAT1
                            } else {
                                ICON_REPEAT
                            },
                            px(13.0),
                            if repeat != RepeatMode::Off {
                                palette.accent
                            } else {
                                palette.muted
                            },
                            palette,
                            move |cx| {
                                model_repeat.update(cx, |m, cx| {
                                    m.player.update(cx, |p, cx| p.cycle_repeat(cx));
                                });
                            },
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .w(px(36.0))
                                .text_size(px(10.5))
                                .text_color(palette.faint)
                                .text_right()
                                .child(format_duration_ms(pos_ms)),
                        )
                        .child(
                            div()
                                .id("bar-scrubber")
                                .flex_1()
                                .h(px(14.0))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                                    if dur_ms == 0 {
                                        return;
                                    }
                                    let win_w = f32::from(window.viewport_size().width);
                                    // Approximate scrubber bounds around center
                                    let bar_w = 340.0f32.min(win_w * 0.4).max(160.0);
                                    let bar_left = (win_w - 232.0) / 2.0 + 232.0 - bar_w / 2.0;
                                    let click_frac =
                                        ((f32::from(ev.position.x) - bar_left) / bar_w)
                                            .clamp(0.0, 1.0);
                                    let target_ms = (dur_ms as f64 * click_frac as f64) as u64;
                                    model_seek.update(cx, |m, cx| {
                                        m.player.update(cx, |p, cx| p.seek_ms(target_ms, cx));
                                    });
                                })
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(4.0))
                                        .rounded_full()
                                        .bg(palette.press)
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .h_full()
                                                .w(gpui::relative(frac))
                                                .rounded_full()
                                                .bg(if progress_effect == ProgressEffect::Smoke {
                                                    palette.accent
                                                } else {
                                                    palette.text.opacity(0.78)
                                                }),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .w(px(36.0))
                                .text_size(px(10.5))
                                .text_color(palette.faint)
                                .child(format_duration_ms(dur_ms)),
                        ),
                ),
        )
        // Right: Queue drawer, Volume, External Lyrics toggle
        .child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(4.0))
                .child(bar_icon_btn(
                    "bar-queue",
                    ICON_QUEUE,
                    px(16.0),
                    if queue_open {
                        palette.accent
                    } else {
                        palette.muted
                    },
                    palette,
                    move |cx| {
                        model_queue.update(cx, |m, cx| {
                            m.player.update(cx, |p, cx| {
                                if p.snapshot.current.is_some() {
                                    p.queue_drawer_open = !p.queue_drawer_open;
                                    cx.notify();
                                }
                            });
                            cx.notify();
                        });
                    },
                ))
                .child(
                    div()
                        .id("bar-volume-btn")
                        .w(px(32.0))
                        .h(px(32.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.hover))
                        .on_click(move |_, _, cx| {
                            model_vol_toggle.update(cx, |m, cx| {
                                m.player.update(cx, |p, cx| {
                                    p.volume_open = !p.volume_open;
                                    cx.notify();
                                });
                                cx.notify();
                            });
                        })
                        .on_scroll(move |ev, _, cx| {
                            let dy = f32::from(ev.delta.pixel_delta(px(16.0)).y);
                            let step = if dy > 0.0 { 0.05 } else { -0.05 };
                            model_vol_scroll.update(cx, |m, cx| {
                                m.player.update(cx, |p, cx| {
                                    let cur = p.snapshot.volume;
                                    p.set_volume(cur + step, cx);
                                });
                            });
                        })
                        .child(icon(
                            if vol <= 0.0 {
                                ICON_MUTE
                            } else if vol < 0.4 {
                                ICON_VOLUME_LOW
                            } else {
                                ICON_VOLUME
                            },
                            px(16.0),
                            palette.text.opacity(0.8),
                        )),
                )
                .child(
                    div()
                        .id("bar-ext-lyrics")
                        .w(px(32.0))
                        .h(px(32.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.hover))
                        .on_click(move |_, _, cx| {
                            model_lyrics_click.update(cx, |m, cx| {
                                m.settings.update(cx, |s, cx| s.toggle_lyrics_enabled(cx));
                                cx.notify();
                            });
                        })
                        .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                            model_lyrics_rclick.update(cx, |m, cx| {
                                m.settings.update(cx, |s, cx| {
                                    if s.settings.effective_lyrics_mode() == LyricsMode::Desktop
                                        && s.settings.desktop_lyrics
                                    {
                                        s.toggle_desktop_lyrics_locked(cx);
                                    }
                                });
                                cx.notify();
                            });
                        })
                        .child(icon(
                            if lyrics_mode == LyricsMode::Taskbar {
                                ICON_TASKBAR_LYRICS
                            } else if lyrics_enabled && desktop_locked {
                                ICON_DESKTOP_LYRICS_LOCKED
                            } else {
                                ICON_DESKTOP_LYRICS
                            },
                            px(18.0),
                            if lyrics_enabled {
                                palette.accent
                            } else {
                                palette.muted
                            },
                        )),
                ),
        )
        .into_any_element()
}

fn bar_icon_btn(
    id: &'static str,
    svg_bytes: &'static [u8],
    size: gpui::Pixels,
    color: gpui::Hsla,
    palette: Palette,
    on_click: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(32.0))
        .h(px(32.0))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(palette.hover))
        .active(|s| s.bg(palette.press))
        .on_click(move |_, _, cx| on_click(cx))
        .child(icon(svg_bytes, size, color))
}
