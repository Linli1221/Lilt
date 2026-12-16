//! Virtualized track list (`uniform_list`) with per-Route cached `UniformListScrollHandle`,
//! VIP badge, multi-script title rendering, artist/album links, heart button, and context menu.

use std::sync::Arc;

use gpui::{
    AnyElement, App, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled,
    UniformListScrollHandle, div, prelude::FluentBuilder, px, uniform_list,
};
use lilt_core::Track;

use crate::components::cover::{cover_box, format_duration};
use crate::icons::{ICON_HEART, ICON_HEART_FILL, ICON_LOCATE, ICON_MORE, ICON_PLAY, icon};
use crate::music_font::styled_music_text;
use crate::state::{AppModel, Route};
use crate::theme::{Palette, radix_green, radix_red};

pub const TRACK_ROW_HEIGHT: f32 = 54.0;

#[allow(clippy::too_many_arguments)]
pub fn render_virtualized_track_list(
    list_id: &'static str,
    model: &Entity<AppModel>,
    tracks: Arc<Vec<Track>>,
    playlist_id: i64,
    show_covers: bool,
    show_album_col: bool,
    search_mode: bool,
    scroll_handle: UniformListScrollHandle,
    palette: Palette,
    cx: &App,
) -> AnyElement {
    let item_count = tracks.len();
    let current_id = model
        .read(cx)
        .player
        .read(cx)
        .snapshot
        .current
        .as_ref()
        .map(|t| t.id);
    let current_index = current_id.and_then(|cid| tracks.iter().position(|t| t.id == cid));
    let liked_ids = model.read(cx).account.read(cx).liked_ids.clone();
    let art = Arc::clone(&model.read(cx).services.art);
    let model_list = model.clone();
    let tracks_for_list = Arc::clone(&tracks);
    let handle_for_locate = scroll_handle.clone();

    div()
        .relative()
        .size_full()
        .child(
            uniform_list(list_id, item_count, move |range, _window, _cx| {
                let mut rows = Vec::with_capacity(range.len());
                for idx in range {
                    let tr = &tracks_for_list[idx];
                    let playing = current_id == Some(tr.id);
                    let liked = liked_ids.contains(&tr.id);
                    rows.push(render_track_row(
                        &model_list,
                        &art,
                        &tracks_for_list,
                        idx,
                        playlist_id,
                        playing,
                        liked,
                        show_covers,
                        show_album_col,
                        search_mode,
                        palette,
                    ));
                }
                rows
            })
            .track_scroll(&scroll_handle)
            .size_full(),
        )
        .when_some(current_index, |el, cur_idx| {
            el.child(
                div()
                    .id("locate-current-track")
                    .absolute()
                    .right(px(20.0))
                    .bottom(px(20.0))
                    .w(px(36.0))
                    .h(px(36.0))
                    .rounded_full()
                    .bg(palette.bg.opacity(0.92))
                    .border_1()
                    .border_color(palette.hairline)
                    .shadow_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.hover))
                    .on_click(move |_, _, _| {
                        handle_for_locate.scroll_to_item(cur_idx, ScrollStrategy::Center);
                    })
                    .child(icon(ICON_LOCATE, px(16.0), palette.accent_text)),
            )
        })
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_track_row(
    model: &Entity<AppModel>,
    art: &Arc<crate::artwork::ArtPipeline>,
    tracks: &Arc<Vec<Track>>,
    index: usize,
    playlist_id: i64,
    playing: bool,
    liked: bool,
    show_covers: bool,
    show_album_col: bool,
    search_mode: bool,
    palette: Palette,
) -> AnyElement {
    let tr = &tracks[index];
    let playable = tr.playable();
    let title_color = if playing {
        radix_green(palette.dark, 11)
    } else {
        palette.text
    };
    let row_bg = if playing {
        palette.accent.opacity(0.10)
    } else {
        gpui::transparent_black()
    };

    let model_click = model.clone();
    let tracks_click = Arc::clone(tracks);
    let tr_click = tr.clone();

    let model_rclick = model.clone();
    let tr_rclick = tr.clone();

    let model_like = model.clone();
    let tr_like = tr.clone();

    let model_more = model.clone();
    let tr_more = tr.clone();

    let model_album = model.clone();
    let album_id = tr.album.id;
    let album_name = tr.album.name.clone();

    let mut full_title = tr.name.clone();
    if let Some(alias) = tr.alias.first() {
        if !alias.is_empty() {
            full_title.push_str(&format!("（{alias}）"));
        }
    }

    div()
        .id(ElementId::Name(SharedString::from(format!(
            "track-row-{}-{}",
            index, tr.id
        ))))
        .h(px(TRACK_ROW_HEIGHT))
        .w_full()
        .px(px(12.0))
        .gap(px(14.0))
        .rounded(px(10.0))
        .flex()
        .items_center()
        .bg(row_bg)
        .when(!playable, |el| el.opacity(0.45))
        .cursor_pointer()
        .hover(move |s| {
            if playing {
                s
            } else {
                s.bg(palette.hover)
            }
        })
        .on_click(move |_, _, cx| {
            if !playable {
                return;
            }
            model_click.update(cx, |m, cx| {
                if playing {
                    m.player.update(cx, |p, cx| p.toggle_play(cx));
                } else if search_mode {
                    m.player.update(cx, |p, cx| p.play_track(tr_click.clone(), cx));
                } else {
                    m.play_tracks(tracks_click.as_ref().clone(), index, cx);
                }
            });
        })
        .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
            model_rclick.update(cx, |m, cx| {
                m.context_menu = Some(crate::state::ContextMenuState {
                    track: tr_rclick.clone(),
                    playlist_id,
                    queue_index: None,
                    position_x: f32::from(ev.position.x),
                    position_y: f32::from(ev.position.y),
                    submenu_add_to_playlist: false,
                    submenu_artists: false,
                });
                cx.notify();
            });
        })
        // Track index / playing indicator
        .child(
            div()
                .w(px(26.0))
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .map(|el| {
                    if playing {
                        el.child(icon(ICON_PLAY, px(13.0), palette.accent))
                    } else {
                        el.child(
                            div()
                                .text_size(px(13.0))
                                .text_color(palette.faint)
                                .child(format!("{}", index + 1)),
                        )
                    }
                }),
        )
        // Cover thumbnail
        .when(show_covers, |el| {
            el.child(cover_box(
                art,
                &tr.album.pic_url,
                96,
                px(38.0),
                px(6.0),
                false,
                palette,
            ))
        })
        // Title + Artists
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(14.0))
                        .truncate()
                        .child(styled_music_text(
                            &full_title,
                            FontWeight::MEDIUM,
                            title_color,
                            true,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .when(!playable, |el| {
                            el.child(
                                div()
                                    .px(px(4.0))
                                    .rounded(px(3.0))
                                    .border_1()
                                    .border_color(palette.accent.opacity(0.6))
                                    .text_size(px(9.0))
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(palette.accent)
                                    .child("VIP"),
                            )
                        })
                        .child(render_artist_links(model, tr, palette))
                        .when(!search_mode && !tr.reason.is_empty(), |el| {
                            el.child(
                                div()
                                    .px(px(6.0))
                                    .py(px(1.0))
                                    .rounded_full()
                                    .bg(palette.accent.opacity(0.10))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.accent)
                                    .child(tr.reason.clone()),
                            )
                        }),
                ),
        )
        // Album column
        .when(show_album_col && !album_name.is_empty(), |el| {
            el.child(
                div()
                    .w(px(200.0))
                    .min_w_0()
                    .text_size(px(12.5))
                    .text_color(palette.muted)
                    .truncate()
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "row-al-{index}-{album_id}"
                            ))))
                            .when(album_id > 0, |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.text_color(palette.text))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        model_album.update(cx, |m, cx| {
                                            m.open_route(Route::Album { id: album_id }, cx);
                                        });
                                    })
                            })
                            .child(styled_music_text(
                                &album_name,
                                FontWeight::NORMAL,
                                palette.muted,
                                false,
                            )),
                    ),
            )
        })
        // Like button
        .child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "row-like-{index}-{}",
                    tr.id
                ))))
                .w(px(28.0))
                .h(px(28.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(palette.press))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    model_like.update(cx, |m, cx| {
                        m.account
                            .update(cx, |acc, cx| acc.toggle_like_track(&tr_like, cx));
                    });
                })
                .child(icon(
                    if liked { ICON_HEART_FILL } else { ICON_HEART },
                    px(15.0),
                    if liked {
                        radix_red(palette.dark, 9)
                    } else {
                        palette.muted
                    },
                )),
        )
        // More menu button
        .child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "row-more-{index}-{}",
                    tr.id
                ))))
                .w(px(28.0))
                .h(px(28.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(palette.press))
                .on_click(move |ev, _, cx| {
                    cx.stop_propagation();
                    let pos = ev.position();
                    model_more.update(cx, |m, cx| {
                        m.context_menu = Some(crate::state::ContextMenuState {
                            track: tr_more.clone(),
                            playlist_id,
                            queue_index: None,
                            position_x: f32::from(pos.x),
                            position_y: f32::from(pos.y),
                            submenu_add_to_playlist: false,
                            submenu_artists: false,
                        });
                        cx.notify();
                    });
                })
                .child(icon(ICON_MORE, px(15.0), palette.muted)),
        )
        // Duration
        .child(
            div()
                .w(px(44.0))
                .text_size(px(12.5))
                .text_color(palette.faint)
                .text_right()
                .child(format_duration(tr.length())),
        )
        .into_any_element()
}

pub fn render_artist_links(model: &Entity<AppModel>, tr: &Track, palette: Palette) -> AnyElement {
    let mut row = div()
        .flex()
        .items_center()
        .min_w_0()
        .overflow_hidden()
        .text_size(px(12.5))
        .text_color(palette.muted);

    for (i, ar) in tr.artists.iter().enumerate() {
        if i > 0 {
            row = row.child(", ");
        }
        if ar.id != 0 {
            let aid = ar.id;
            let name = ar.name.clone();
            let model_ar = model.clone();
            row = row.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "ar-link-{}-{}-{}",
                        tr.id, i, aid
                    ))))
                    .cursor_pointer()
                    .hover(|s| s.text_color(palette.text))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        model_ar.update(cx, |m, cx| {
                            m.open_route(
                                Route::Artist {
                                    id: aid,
                                    tab: Default::default(),
                                },
                                cx,
                            );
                        });
                    })
                    .child(name),
            );
        } else {
            row = row.child(ar.name.clone());
        }
    }
    row.into_any_element()
}
