//! Pages: Playlist (My & Favorited + Liked Collection), Artist, Album, and User Profile.

use std::sync::Arc;

use gpui::{
    AnyElement, App, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use lilt_core::Membership;

use crate::components::cards::{
    album_card, centered_message, pill_button, playlist_card, section_title, segmented_control,
};
use crate::components::cover::{cover_fill, format_plays};
use crate::components::track_list::render_virtualized_track_list;
use crate::icons::{ICON_HEART, ICON_HEART_FILL, ICON_PLAY, ICON_RELOAD, ICON_SHUFFLE, icon};
use crate::state::library::first_playable;
use crate::state::{AppModel, ArtistTab, Route};
use crate::theme::{Palette, radix_green, radix_red, radix_sage};

pub fn render_playlist_page(
    model: &Entity<AppModel>,
    id: i64,
    tab: usize,
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let m = model.read(cx);
    let acc = m.account.read(cx);
    let lib = m.library.read(cx);
    let is_liked_pl = acc.is_liked_playlist(id);
    let editable = acc.editable_playlist(id).is_some();
    let is_saved = acc.saved_playlist(id).is_some();
    let pl_opt = lib.playlists.peek(&id).cloned();
    let loading = lib.loading_playlists.contains(&id);
    let err = lib.playlist_errors.get(&id).cloned();
    let art = Arc::clone(&m.services.art);

    if is_liked_pl && tab == 1 {
        let liked_albums = acc.liked_albums.clone();
        let scroll = model.update(cx, |m, _| m.page_scroll_handle(&Route::Playlist { id, tab }));
        let model_seg = model.clone();
        let model_refresh = model.clone();
        return div()
            .id("liked-albums-page")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .px(px(40.0))
            .pt(px(12.0))
            .pb(px(48.0))
            .flex()
            .flex_col()
            .child(div().mb(px(18.0)).child(segmented_control(
                "liked-tabs",
                &["单曲", "专辑"],
                1,
                palette,
                move |next_tab, cx| {
                    model_seg.update(cx, |m, cx| {
                        m.replace_route_tab(Route::Playlist { id, tab: next_tab }, cx);
                    });
                },
            )))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .mb(px(18.0))
                    .child(
                        div()
                            .text_size(px(24.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.text)
                            .child(format!("收藏的专辑 ({})", liked_albums.albums.len())),
                    )
                    .child(pill_button(
                        "liked-albums-refresh",
                        Some(ICON_RELOAD),
                        "刷新",
                        palette.hover,
                        palette.text,
                        move |cx| {
                            model_refresh.update(cx, |m, cx| {
                                m.account.update(cx, |acc, cx| acc.load_liked_albums(true, cx));
                            });
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(20.0))
                    .children(
                        liked_albums
                            .albums
                            .iter()
                            .map(|al| album_card(model, al, &art, true, palette)),
                    ),
            )
            .into_any_element();
    }

    let Some(pl) = pl_opt else {
        if loading {
            return centered_message("正在加载歌单…", None, palette, None);
        }
        let model_retry = model.clone();
        return centered_message(
            err.as_deref().unwrap_or("歌单加载失败"),
            Some("重试"),
            palette,
            Some(Arc::new(move |cx| {
                model_retry.update(cx, |m, cx| {
                    m.library.update(cx, |lib, cx| lib.load_playlist(id, false, cx));
                });
            })),
        );
    };

    let tracks = Arc::new(pl.tracks.clone());
    let list_handle = model.update(cx, |m, _| m.list_scroll_handle(&Route::Playlist { id, tab }));
    let kind_label = if is_liked_pl {
        "收藏".to_string()
    } else if !pl.update_freq.is_empty() {
        format!("榜单 · {}", pl.update_freq)
    } else {
        "歌单".to_string()
    };

    let mut meta_parts = Vec::new();
    if !pl.creator.nickname.is_empty() {
        meta_parts.push(pl.creator.nickname.clone());
    }
    meta_parts.push(format!("{} 首", tracks.len()));
    if pl.play_count > 0.0 {
        meta_parts.push(format!("{} 次播放", format_plays(pl.play_count)));
    }

    let model_play = model.clone();
    let model_shuf = model.clone();
    let model_rename = model.clone();
    let model_delete = model.clone();
    let model_unfav = model.clone();
    let model_seg = model.clone();
    let tracks_play = Arc::clone(&tracks);
    let tracks_shuf = Arc::clone(&tracks);
    let pl_name_rename = pl.name.clone();
    let pl_name_del = pl.name.clone();
    let pl_name_unfav = pl.name.clone();

    div()
        .size_full()
        .flex()
        .flex_col()
        .px(px(28.0))
        .pt(px(12.0))
        .child(
            div()
                .px(px(12.0))
                .pb(px(22.0))
                .flex()
                .items_end()
                .gap(px(28.0))
                .child(
                    div()
                        .w(px(200.0))
                        .h(px(200.0))
                        .rounded(px(14.0))
                        .shadow_lg()
                        .child(cover_fill(&art, pl.cover(), 600, px(14.0), false, palette)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.accent)
                                .child(kind_label),
                        )
                        .child(
                            div()
                                .text_size(px(30.0))
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .text_color(palette.text)
                                .line_clamp(2)
                                .child(pl.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(palette.muted)
                                .truncate()
                                .child(meta_parts.join(" · ")),
                        )
                        .when(!pl.description.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(palette.muted)
                                    .line_clamp(2)
                                    .child(pl.description.replace('\n', " ")),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .mt(px(8.0))
                                .child(pill_button(
                                    "pl-play",
                                    Some(ICON_PLAY),
                                    "播放",
                                    palette.accent,
                                    palette.on_accent,
                                    move |cx| {
                                        model_play.update(cx, |m, cx| {
                                            m.player.update(cx, |p, cx| {
                                                if p.snapshot.shuffle {
                                                    p.toggle_shuffle(cx);
                                                }
                                            });
                                            let idx = first_playable(&tracks_play);
                                            m.play_tracks(tracks_play.as_ref().clone(), idx, cx);
                                        });
                                    },
                                ))
                                .child(pill_button(
                                    "pl-shuf",
                                    Some(ICON_SHUFFLE),
                                    "随机播放",
                                    palette.hover,
                                    palette.text,
                                    move |cx| {
                                        model_shuf.update(cx, |m, cx| {
                                            m.player.update(cx, |p, cx| {
                                                if !p.snapshot.shuffle {
                                                    p.toggle_shuffle(cx);
                                                }
                                            });
                                            let idx = first_playable(&tracks_shuf);
                                            m.play_tracks(tracks_shuf.as_ref().clone(), idx, cx);
                                        });
                                    },
                                ))
                                .when(editable, |el| {
                                    el.child(pill_button(
                                        "pl-rename",
                                        None,
                                        "重命名",
                                        palette.hover,
                                        palette.text,
                                        move |cx| {
                                            model_rename.update(cx, |m, cx| {
                                                m.open_rename_playlist_dialog(
                                                    id,
                                                    pl_name_rename.clone(),
                                                    cx,
                                                );
                                            });
                                        },
                                    ))
                                    .child(pill_button(
                                        "pl-delete",
                                        None,
                                        "删除歌单",
                                        palette.danger_bg,
                                        palette.danger,
                                        move |cx| {
                                            model_delete.update(cx, |m, cx| {
                                                m.open_delete_playlist_dialog(
                                                    id,
                                                    pl_name_del.clone(),
                                                    false,
                                                    cx,
                                                );
                                            });
                                        },
                                    ))
                                })
                                .when(!editable && is_saved, |el| {
                                    el.child(pill_button(
                                        "pl-unfav",
                                        None,
                                        "取消收藏",
                                        palette.hover,
                                        palette.danger,
                                        move |cx| {
                                            model_unfav.update(cx, |m, cx| {
                                                m.open_delete_playlist_dialog(
                                                    id,
                                                    pl_name_unfav.clone(),
                                                    true,
                                                    cx,
                                                );
                                            });
                                        },
                                    ))
                                }),
                        ),
                ),
        )
        .when(is_liked_pl, |el| {
            el.child(div().px(px(12.0)).pb(px(12.0)).child(segmented_control(
                "liked-tabs",
                &["单曲", "专辑"],
                0,
                palette,
                move |next_tab, cx| {
                    model_seg.update(cx, |m, cx| {
                        m.replace_route_tab(Route::Playlist { id, tab: next_tab }, cx);
                    });
                },
            )))
        })
        .child(
            div()
                .flex_1()
                .min_h_0()
                .child(render_virtualized_track_list(
                    "playlist-tracks",
                    model,
                    tracks,
                    id,
                    true,
                    true,
                    false,
                    list_handle,
                    palette,
                    cx,
                )),
        )
        .into_any_element()
}

pub fn render_artist_page(
    model: &Entity<AppModel>,
    id: i64,
    tab: ArtistTab,
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let m = model.read(cx);
    let data = m.library.read(cx).artists.peek(&id).cloned();
    let Some(data) = data else {
        return centered_message("正在加载歌手…", None, palette, None);
    };
    let Some(profile) = data.profile else {
        if data.loading {
            return centered_message("正在加载歌手…", None, palette, None);
        }
        let model_retry = model.clone();
        return centered_message(
            data.error.as_deref().unwrap_or("歌手加载失败"),
            Some("重试"),
            palette,
            Some(Arc::new(move |cx| {
                model_retry.update(cx, |m, cx| {
                    m.library.update(cx, |lib, cx| lib.load_artist(id, tab, cx));
                });
            })),
        );
    };

    let art = Arc::clone(&m.services.art);
    let photo = if profile.avatar.is_empty() {
        &profile.pic_url
    } else {
        &profile.avatar
    };
    let mut meta = Vec::new();
    if !profile.trans.is_empty() {
        meta.push(profile.trans.clone());
    }
    if profile.music_size > 0 {
        meta.push(format!("{} 首歌曲", profile.music_size));
    }
    if profile.album_size > 0 {
        meta.push(format!("{} 张专辑", profile.album_size));
    }

    let songs = Arc::new(profile.songs.clone());
    let list_handle = model.update(cx, |m, _| m.list_scroll_handle(&Route::Artist { id, tab }));
    let model_play = model.clone();
    let model_shuf = model.clone();
    let model_tab = model.clone();
    let songs_play = Arc::clone(&songs);
    let songs_shuf = Arc::clone(&songs);

    let tab_idx = match tab {
        ArtistTab::Hot => 0,
        ArtistTab::Latest => 1,
        ArtistTab::Albums => 2,
        ArtistTab::Events => 3,
    };

    div()
        .size_full()
        .flex()
        .flex_col()
        .px(px(28.0))
        .pt(px(12.0))
        .child(
            div()
                .px(px(12.0))
                .pb(px(18.0))
                .flex()
                .items_end()
                .gap(px(28.0))
                .child(
                    div()
                        .w(px(196.0))
                        .h(px(196.0))
                        .rounded_full()
                        .shadow_lg()
                        .child(cover_fill(&art, photo, 600, px(999.0), false, palette)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.accent)
                                .child("歌手"),
                        )
                        .child(
                            div()
                                .text_size(px(30.0))
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .text_color(palette.text)
                                .child(profile.artist.name.clone()),
                        )
                        .when(!meta.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(palette.muted)
                                    .child(meta.join(" · ")),
                            )
                        })
                        .when(!profile.brief_desc.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(palette.muted)
                                    .line_clamp(2)
                                    .child(profile.brief_desc.replace('\n', " ")),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .gap(px(10.0))
                                .mt(px(8.0))
                                .child(pill_button(
                                    "ar-play",
                                    Some(ICON_PLAY),
                                    "播放",
                                    palette.accent,
                                    palette.on_accent,
                                    move |cx| {
                                        model_play.update(cx, |m, cx| {
                                            let idx = first_playable(&songs_play);
                                            m.play_tracks(songs_play.as_ref().clone(), idx, cx);
                                        });
                                    },
                                ))
                                .child(pill_button(
                                    "ar-shuf",
                                    Some(ICON_SHUFFLE),
                                    "随机播放",
                                    palette.hover,
                                    palette.text,
                                    move |cx| {
                                        model_shuf.update(cx, |m, cx| {
                                            m.player.update(cx, |p, cx| {
                                                if !p.snapshot.shuffle {
                                                    p.toggle_shuffle(cx);
                                                }
                                            });
                                            let idx = first_playable(&songs_shuf);
                                            m.play_tracks(songs_shuf.as_ref().clone(), idx, cx);
                                        });
                                    },
                                )),
                        ),
                ),
        )
        .child(
            div()
                .px(px(12.0))
                .pb(px(12.0))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(19.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text)
                        .child(tab.label()),
                )
                .child(segmented_control(
                    "artist-tabs",
                    &["热门歌曲", "最新歌曲", "专辑", "动态"],
                    tab_idx,
                    palette,
                    move |idx, cx| {
                        let next_tab = match idx {
                            1 => ArtistTab::Latest,
                            2 => ArtistTab::Albums,
                            3 => ArtistTab::Events,
                            _ => ArtistTab::Hot,
                        };
                        model_tab.update(cx, |m, cx| {
                            m.replace_route_tab(Route::Artist { id, tab: next_tab }, cx);
                        });
                    },
                )),
        )
        .child(div().flex_1().min_h_0().map(|el| match tab {
            ArtistTab::Hot | ArtistTab::Latest => el.child(render_virtualized_track_list(
                "artist-tracks",
                model,
                songs,
                0,
                true,
                true,
                false,
                list_handle,
                palette,
                cx,
            )),
            ArtistTab::Albums => el.child(centered_message("暂无专辑", None, palette, None)),
            ArtistTab::Events => el.child(centered_message("暂无动态", None, palette, None)),
        }))
        .into_any_element()
}

pub fn render_album_page(
    model: &Entity<AppModel>,
    id: i64,
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let m = model.read(cx);
    let data = m.library.read(cx).albums.peek(&id).cloned();
    let Some(data) = data else {
        return centered_message("正在加载专辑…", None, palette, None);
    };
    let Some(al) = data.album else {
        if data.loading {
            return centered_message("正在加载专辑…", None, palette, None);
        }
        let model_retry = model.clone();
        return centered_message(
            data.error.as_deref().unwrap_or("专辑加载失败"),
            Some("重试"),
            palette,
            Some(Arc::new(move |cx| {
                model_retry.update(cx, |m, cx| {
                    m.library.update(cx, |lib, cx| lib.load_album(id, cx));
                });
            })),
        );
    };

    let art = Arc::clone(&m.services.art);
    let songs = Arc::new(al.songs.clone());
    let list_handle = model.update(cx, |m, _| m.list_scroll_handle(&Route::Album { id }));
    let mut meta = Vec::new();
    let an = al.artist_names();
    if !an.is_empty() {
        meta.push(an);
    }
    if al.publish_time > 0 {
        if let Some(dt) = chrono::DateTime::from_timestamp_millis(al.publish_time) {
            meta.push(dt.format("%Y-%m-%d").to_string());
        }
    }
    meta.push(format!("{} 首", songs.len()));
    if !al.company.is_empty() {
        meta.push(al.company.clone());
    }

    let model_play = model.clone();
    let model_like = model.clone();
    let songs_play = Arc::clone(&songs);

    div()
        .size_full()
        .flex()
        .flex_col()
        .px(px(28.0))
        .pt(px(12.0))
        .child(
            div()
                .px(px(12.0))
                .pb(px(22.0))
                .flex()
                .items_end()
                .gap(px(28.0))
                .child(
                    div()
                        .w(px(200.0))
                        .h(px(200.0))
                        .rounded(px(14.0))
                        .shadow_lg()
                        .child(cover_fill(
                            &art,
                            &al.album.pic_url,
                            600,
                            px(14.0),
                            false,
                            palette,
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.accent)
                                .child("专辑"),
                        )
                        .child(
                            div()
                                .text_size(px(30.0))
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .text_color(palette.text)
                                .line_clamp(2)
                                .child(al.album.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(palette.muted)
                                .truncate()
                                .child(meta.join(" · ")),
                        )
                        .when(!al.description.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(palette.muted)
                                    .line_clamp(2)
                                    .child(al.description.replace('\n', " ")),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .mt(px(8.0))
                                .child(pill_button(
                                    "al-play",
                                    Some(ICON_PLAY),
                                    "播放",
                                    palette.accent,
                                    palette.on_accent,
                                    move |cx| {
                                        model_play.update(cx, |m, cx| {
                                            let idx = first_playable(&songs_play);
                                            m.play_tracks(songs_play.as_ref().clone(), idx, cx);
                                        });
                                    },
                                ))
                                .child(
                                    div()
                                        .id("al-like-btn")
                                        .w(px(36.0))
                                        .h(px(36.0))
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(palette.hover))
                                        .on_click(move |_, _, cx| {
                                            model_like.update(cx, |m, cx| {
                                                m.library.update(cx, |lib, cx| {
                                                    lib.toggle_album_like(id, cx)
                                                });
                                            });
                                        })
                                        .child(icon(
                                            if data.liked {
                                                ICON_HEART_FILL
                                            } else {
                                                ICON_HEART
                                            },
                                            px(20.0),
                                            if data.liked {
                                                radix_red(palette.dark, 9)
                                            } else {
                                                palette.muted
                                            },
                                        )),
                                ),
                        ),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .child(render_virtualized_track_list(
                    "album-tracks",
                    model,
                    songs,
                    0,
                    false,
                    false,
                    false,
                    list_handle,
                    palette,
                    cx,
                )),
        )
        .into_any_element()
}

pub fn render_user_page(
    model: &Entity<AppModel>,
    id: i64,
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let m = model.read(cx);
    let acc = m.account.read(cx);
    let own = acc.profile.as_ref().is_some_and(|p| p.user_id == id);
    let membership = acc.membership;
    let data = m.library.read(cx).users.peek(&id).cloned();

    let Some(data) = data else {
        return centered_message("正在加载用户…", None, palette, None);
    };
    let Some(user) = data.user else {
        if data.loading {
            return centered_message("正在加载用户…", None, palette, None);
        }
        let model_retry = model.clone();
        return centered_message(
            data.error.as_deref().unwrap_or("用户加载失败"),
            Some("重试"),
            palette,
            Some(Arc::new(move |cx| {
                model_retry.update(cx, |m, cx| {
                    m.library.update(cx, |lib, cx| lib.load_user(id, own, cx));
                });
            })),
        );
    };

    let art = Arc::clone(&m.services.art);
    let scroll = model.update(cx, |m, _| m.page_scroll_handle(&Route::User { id }));
    let (badge_label, badge_fg, badge_bg) = match membership {
        Membership::Super => ("超级会员", palette.amber, palette.amber_bg),
        Membership::Green => (
            "绿钻会员",
            radix_green(palette.dark, 11),
            radix_green(palette.dark, 3),
        ),
        Membership::Free => ("免费账号", palette.muted, radix_sage(palette.dark, 3)),
        Membership::Unknown => ("会员状态未知", palette.muted, radix_sage(palette.dark, 3)),
    };

    div()
        .id("user-page")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .px(px(40.0))
        .pt(px(12.0))
        .pb(px(48.0))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(28.0))
                .child(
                    div()
                        .w(px(196.0))
                        .h(px(196.0))
                        .rounded_full()
                        .shadow_lg()
                        .child(cover_fill(
                            &art,
                            &user.avatar_url,
                            600,
                            px(999.0),
                            false,
                            palette,
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(30.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text)
                                .child(user.nickname.clone()),
                        )
                        .when(own, |el| {
                            el.child(
                                div()
                                    .flex()
                                    .child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(3.0))
                                            .rounded(px(4.0))
                                            .bg(badge_bg)
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(badge_fg)
                                            .child(badge_label),
                                    ),
                            )
                        })
                        .when(!user.signature.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(palette.muted)
                                    .line_clamp(2)
                                    .child(user.signature.clone()),
                            )
                        }),
                ),
        )
        .child(section_title("创建的歌单", palette))
        .map(|el| {
            if data.playlists.is_empty() {
                el.child(
                    div()
                        .py(px(24.0))
                        .text_size(px(13.0))
                        .text_color(palette.muted)
                        .child("暂无公开歌单"),
                )
            } else {
                el.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(20.0))
                        .children(
                            data.playlists
                                .iter()
                                .map(|pl| playlist_card(model, pl, &art, palette)),
                        ),
                )
            }
        })
        .into_any_element()
}
