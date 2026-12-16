//! Pages: Home, Daily Recommend, Recommended Playlists, and Song Shelf Detail.

use std::sync::Arc;

use chrono::{Datelike, Local, Timelike};
use gpui::{
    AnyElement, App, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use lilt_core::Track;

use crate::components::cards::{
    centered_message, page_heading, pill_button, playlist_card, section_title,
};
use crate::components::cover::{cover_box, cover_fill, greeting_for_hour, weekday_zh};
use crate::components::track_list::render_virtualized_track_list;
use crate::icons::{
    ICON_BACK, ICON_FORWARD, ICON_PAUSE, ICON_PLAY, ICON_RELOAD, ICON_SHUFFLE, ICON_USER, icon,
};
use crate::music_font::styled_music_text;
use crate::state::library::first_playable;
use crate::state::{AppModel, Route};
use crate::theme::{Palette, radix_green, radix_paper, radix_sage};

pub fn render_home_page(model: &Entity<AppModel>, palette: Palette, cx: &mut App) -> AnyElement {
    let scroll = model.update(cx, |m, _| m.page_scroll_handle(&Route::Home));
    let m = model.read(cx);
    let home = m.home.read(cx);
    let acc = m.account.read(cx);

    let loading = home.featured.is_empty() && home.charts.is_empty() && home.loading;
    if home.featured.is_empty() && home.charts.is_empty() && !home.loading {
        if let Some(ref err) = home.error {
            let model_retry = model.clone();
            return centered_message(
                err,
                Some("重试"),
                palette,
                Some(Arc::new(move |cx| {
                    model_retry.update(cx, |m, cx| m.home.update(cx, |h, cx| h.load_home(cx)));
                })),
            );
        }
    }

    let now = Local::now();
    let mut hello = greeting_for_hour(now.hour()).to_string();
    if let Some(ref prof) = acc.profile {
        hello.push('，');
        hello.push_str(&prof.nickname);
    }
    let date_sub = format!(
        "{}月{}日 {}",
        now.month(),
        now.day(),
        weekday_zh(now.weekday())
    );

    let signed_in = acc.profile.is_some();
    let shelves_busy = home.shelves_loading;
    let daily = home.daily.clone();
    let rec_playlists = home.rec_playlists.clone();
    let featured = home.featured.clone();
    let song_shelves = home.song_shelves.clone();
    let shelf_pagers = home.shelf_pagers.clone();
    let art = Arc::clone(&m.services.art);

    let model_refresh = model.clone();
    let model_rec_all = model.clone();
    let model_square = model.clone();

    div()
        .id("home-page")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .px(px(40.0))
        .pt(px(12.0))
        .pb(px(48.0))
        .flex()
        .flex_col()
        // Greeting + refresh shelves button
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(page_heading(&hello, &date_sub, palette))
                .when(signed_in, |el| {
                    el.child(
                        div()
                            .id("home-refresh-shelves")
                            .h(px(32.0))
                            .px(px(10.0))
                            .gap(px(5.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_color(palette.muted)
                            .hover(|s| s.bg(palette.hover).text_color(palette.text))
                            .on_click(move |_, _, cx| {
                                if !shelves_busy {
                                    model_refresh.update(cx, |m, cx| {
                                        m.home.update(cx, |h, cx| h.load_song_shelves(cx));
                                    });
                                }
                            })
                            .child(icon(ICON_RELOAD, px(14.0), palette.muted))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .child(if shelves_busy { "更新中…" } else { "换一批" }),
                            ),
                    )
                }),
        )
        .when(loading, |el| {
            el.child(
                div()
                    .h(px(212.0))
                    .w_full()
                    .rounded(px(24.0))
                    .bg(palette.hover)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(palette.muted)
                    .child("正在加载首页推荐…"),
            )
        })
        .when(!loading, |el| {
            el
                // Daily Recommend Hero Card
                .when(signed_in && !daily.is_empty(), |el| {
                    el.child(render_daily_hero_card(model, &daily, &now, palette, cx))
                })
                // Song Shelf #0
                .when(!song_shelves.is_empty(), |el| {
                    let page_idx = shelf_pagers.first().map_or(0, |p| p.page);
                    el.child(render_song_shelf_section(
                        model,
                        0,
                        &song_shelves[0],
                        page_idx,
                        palette,
                        cx,
                    ))
                })
                // Recommended Playlists
                .when(!rec_playlists.is_empty(), |el| {
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .mt(px(28.0))
                            .mb(px(12.0))
                            .child(
                                div()
                                    .text_size(px(19.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.text)
                                    .child("今日为你推荐"),
                            )
                            .child(
                                div()
                                    .id("home-rec-all")
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .text_size(px(12.5))
                                    .text_color(palette.muted)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(palette.hover).text_color(palette.text))
                                    .on_click(move |_, _, cx| {
                                        model_rec_all.update(cx, |m, cx| {
                                            m.open_route(Route::RecommendedPlaylists, cx);
                                        });
                                    })
                                    .child("查看全部 ›"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(20.0))
                            .children(
                                rec_playlists
                                    .iter()
                                    .take(10)
                                    .map(|pl| playlist_card(model, pl, &art, palette)),
                            ),
                    )
                })
                .when(!signed_in, |el| {
                    let model_login = model.clone();
                    el.child(
                        div()
                            .mt(px(24.0))
                            .p(px(16.0))
                            .rounded(px(14.0))
                            .bg(palette.hover)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text)
                                    .child("登录 QQ 音乐，获取每日推荐与专属歌单"),
                            )
                            .child(pill_button(
                                "home-login-btn",
                                Some(ICON_USER),
                                "登录查看推荐",
                                palette.accent,
                                palette.on_accent,
                                move |cx| {
                                    model_login.update(cx, |m, cx| {
                                        m.account.update(cx, |acc, cx| acc.open_login(false, cx));
                                        cx.notify();
                                    });
                                },
                            )),
                    )
                })
                // Song Shelves #1..3
                .children(song_shelves.iter().enumerate().skip(1).take(2).map(|(idx, shelf)| {
                    let page_idx = shelf_pagers.get(idx).map_or(0, |p| p.page);
                    render_song_shelf_section(model, idx, shelf, page_idx, palette, cx)
                }))
                // Featured Playlists + Plaza entry
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .mt(px(30.0))
                        .mb(px(14.0))
                        .child(
                            div()
                                .text_size(px(19.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text)
                                .child("精选歌单"),
                        )
                        .child(
                            div()
                                .id("open-square-btn")
                                .h(px(30.0))
                                .px(px(10.0))
                                .gap(px(4.0))
                                .rounded(px(6.0))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .text_color(palette.muted)
                                .hover(|s| s.bg(palette.hover).text_color(palette.text))
                                .on_click(move |_, _, cx| {
                                    model_square.update(cx, |m, cx| {
                                        m.open_route(Route::PlaylistPlaza, cx);
                                    });
                                })
                                .child(div().text_size(px(12.5)).child("歌单广场"))
                                .child(icon(ICON_FORWARD, px(13.0), palette.muted)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(20.0))
                        .children(
                            featured
                                .iter()
                                .map(|pl| playlist_card(model, pl, &art, palette)),
                        ),
                )
        })
        .into_any_element()
}

fn render_daily_hero_card(
    model: &Entity<AppModel>,
    songs: &[Track],
    now: &chrono::DateTime<Local>,
    palette: Palette,
    cx: &App,
) -> AnyElement {
    let m = model.read(cx);
    let snap = &m.player.read(cx).snapshot;
    let art = Arc::clone(&m.services.art);
    let ours = snap.current.is_some()
        && snap.queue.len() == songs.len()
        && !songs.is_empty()
        && snap.queue.first().map(|t| t.id) == Some(songs[0].id);
    let playing = ours && snap.playing;

    let first_cover = songs
        .first()
        .map(|s| s.album.pic_url.clone())
        .unwrap_or_default();
    let tint = art
        .get_or_request(&first_cover, 600, true, false)
        .and_then(|d| d.tint)
        .unwrap_or_else(|| radix_green(true, 4));

    let artists_summary: String = songs
        .iter()
        .filter_map(|t| t.artists.first().map(|a| a.name.as_str()))
        .take(3)
        .collect::<Vec<_>>()
        .join("、");

    let model_open = model.clone();
    let model_play = model.clone();
    let songs_play = songs.to_vec();

    div()
        .id("daily-hero-card")
        .h(px(212.0))
        .w_full()
        .rounded(px(24.0))
        .bg(tint.opacity(0.88))
        .border_1()
        .border_color(radix_paper().opacity(0.14))
        .shadow_lg()
        .px(px(32.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(24.0))
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            model_open.update(cx, |m, cx| m.open_route(Route::DailyRecommend, cx));
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(radix_paper().opacity(0.75))
                        .child(format!(
                            "{}月{}日 {} · QQ 音乐每日推荐",
                            now.month(),
                            now.day(),
                            weekday_zh(now.weekday())
                        )),
                )
                .child(
                    div()
                        .text_size(px(32.0))
                        .font_weight(FontWeight::EXTRA_BOLD)
                        .text_color(radix_paper())
                        .child("每日推荐"),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(radix_paper().opacity(0.84))
                        .truncate()
                        .child(format!("{} 等 {} 首", artists_summary, songs.len())),
                )
                .child(
                    div().mt(px(10.0)).flex().child(pill_button(
                        "daily-hero-play",
                        Some(if playing { ICON_PAUSE } else { ICON_PLAY }),
                        if playing {
                            "正在播放"
                        } else if ours {
                            "继续播放"
                        } else {
                            "播放"
                        },
                        radix_paper(),
                        radix_sage(false, 12),
                        move |cx| {
                            model_play.update(cx, |m, cx| {
                                if ours {
                                    m.player.update(cx, |p, cx| p.toggle_play(cx));
                                } else {
                                    let idx = first_playable(&songs_play);
                                    m.play_tracks(songs_play.clone(), idx, cx);
                                }
                            });
                        },
                    )),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .children(songs.iter().take(3).enumerate().map(|(i, tr)| {
                    let size = 148.0 - (i as f32) * 18.0;
                    div()
                        .w(px(size))
                        .h(px(size))
                        .rounded(px(12.0))
                        .shadow_md()
                        .child(cover_fill(
                            &art,
                            &tr.album.pic_url,
                            300,
                            px(12.0),
                            false,
                            palette,
                        ))
                })),
        )
        .into_any_element()
}

fn render_song_shelf_section(
    model: &Entity<AppModel>,
    shelf_idx: usize,
    shelf: &lilt_core::SongShelf,
    page: usize,
    palette: Palette,
    cx: &App,
) -> AnyElement {
    let page_size = 6usize;
    let total = shelf.tracks.len();
    let total_pages = total.div_ceil(page_size).max(1);
    let clamped_page = page.min(total_pages - 1);
    let start = (clamped_page * page_size).min(total.saturating_sub(page_size));
    let end = (start + page_size).min(total);
    let art = Arc::clone(&model.read(cx).services.art);
    let current_id = model
        .read(cx)
        .player
        .read(cx)
        .snapshot
        .current
        .as_ref()
        .map(|t| t.id);

    let model_prev = model.clone();
    let model_next = model.clone();
    let model_open = model.clone();
    let shelf_title = shelf.title.clone();

    div()
        .mt(px(26.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "shelf-title-{shelf_idx}"
                        ))))
                        .flex_1()
                        .text_size(px(19.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text)
                        .cursor_pointer()
                        .hover(|s| s.text_color(palette.accent_text))
                        .on_click(move |_, _, cx| {
                            model_open.update(cx, |m, cx| {
                                m.open_route(
                                    Route::SongShelf {
                                        index: shelf_idx,
                                        title: shelf_title.clone(),
                                    },
                                    cx,
                                );
                            });
                        })
                        .child(shelf.title.clone()),
                )
                .when(total_pages > 1, |el| {
                    el.child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "shelf-prev-{shelf_idx}"
                            ))))
                            .w(px(30.0))
                            .h(px(30.0))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.hover))
                            .on_click(move |_, _, cx| {
                                model_prev.update(cx, |m, cx| {
                                    m.home.update(cx, |h, cx| {
                                        h.move_shelf_page(shelf_idx, -1, cx);
                                    });
                                });
                            })
                            .child(icon(ICON_BACK, px(15.0), palette.muted)),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "shelf-next-{shelf_idx}"
                            ))))
                            .w(px(30.0))
                            .h(px(30.0))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.hover))
                            .on_click(move |_, _, cx| {
                                model_next.update(cx, |m, cx| {
                                    m.home.update(cx, |h, cx| {
                                        h.move_shelf_page(shelf_idx, 1, cx);
                                    });
                                });
                            })
                            .child(icon(ICON_FORWARD, px(15.0), palette.muted)),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(12.0))
                .children((start..end).map(|i| {
                    let tr = &shelf.tracks[i];
                    let is_cur = current_id == Some(tr.id);
                    let model_click = model.clone();
                    let tracks_all = shelf.tracks.clone();

                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "shelf-{shelf_idx}-tr-{i}-{}",
                            tr.id
                        ))))
                        .w(px(280.0))
                        .h(px(68.0))
                        .p(px(8.0))
                        .gap(px(10.0))
                        .rounded(px(8.0))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .when(is_cur, |el| el.bg(palette.accent.opacity(0.10)))
                        .hover(|s| s.bg(palette.hover))
                        .on_click(move |_, _, cx| {
                            model_click.update(cx, |m, cx| {
                                if is_cur {
                                    m.player.update(cx, |p, cx| p.toggle_play(cx));
                                } else {
                                    m.play_tracks(tracks_all.clone(), i, cx);
                                }
                            });
                        })
                        .child(cover_box(
                            &art,
                            &tr.album.pic_url,
                            120,
                            px(48.0),
                            px(6.0),
                            false,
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
                                            FontWeight::MEDIUM,
                                            if is_cur {
                                                radix_green(palette.dark, 11)
                                            } else {
                                                palette.text
                                            },
                                            true,
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(palette.muted)
                                        .truncate()
                                        .child(tr.artist_names()),
                                ),
                        )
                })),
        )
        .into_any_element()
}

pub fn render_daily_page(model: &Entity<AppModel>, palette: Palette, cx: &mut App) -> AnyElement {
    let m = model.read(cx);
    let home = m.home.read(cx);
    let songs = Arc::new(home.daily.clone());
    let loading = songs.is_empty() && home.loading;

    if songs.is_empty() && !loading {
        let model_retry = model.clone();
        return centered_message(
            "暂时没有推荐",
            Some("重试"),
            palette,
            Some(Arc::new(move |cx| {
                model_retry.update(cx, |m, cx| m.home.update(cx, |h, cx| h.load_home(cx)));
            })),
        );
    }

    let now = Local::now();
    let art = Arc::clone(&m.services.art);
    let first_cover = songs
        .first()
        .map(|s| s.album.pic_url.clone())
        .unwrap_or_default();
    let list_handle = model.update(cx, |m, _| m.list_scroll_handle(&Route::DailyRecommend));

    let model_play = model.clone();
    let model_shuf = model.clone();
    let songs_play = Arc::clone(&songs);
    let songs_shuf = Arc::clone(&songs);

    div()
        .size_full()
        .flex()
        .flex_col()
        .px(px(28.0))
        .pt(px(12.0))
        .child(
            div()
                .flex()
                .items_end()
                .gap(px(28.0))
                .pb(px(22.0))
                .px(px(12.0))
                .child(
                    div()
                        .w(px(180.0))
                        .h(px(180.0))
                        .rounded(px(14.0))
                        .relative()
                        .shadow_lg()
                        .overflow_hidden()
                        .child(cover_fill(
                            &art,
                            &first_cover,
                            600,
                            px(14.0),
                            false,
                            palette,
                        ))
                        .child(
                            div()
                                .absolute()
                                .left(px(16.0))
                                .bottom(px(14.0))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(56.0))
                                        .font_weight(FontWeight::LIGHT)
                                        .text_color(radix_paper())
                                        .child(format!("{}", now.day())),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(radix_paper().opacity(0.85))
                                        .child(format!(
                                            "{}月 · {}",
                                            now.month(),
                                            weekday_zh(now.weekday())
                                        )),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.accent)
                                .child("每日推荐"),
                        )
                        .child(
                            div()
                                .text_size(px(30.0))
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .text_color(palette.text)
                                .child("每日歌曲推荐"),
                        )
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(palette.muted)
                                .child(format!("{} 首 · 根据你的音乐口味生成", songs.len())),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(10.0))
                                .mt(px(8.0))
                                .child(pill_button(
                                    "daily-play-all",
                                    Some(ICON_PLAY),
                                    "播放全部",
                                    palette.accent,
                                    palette.on_accent,
                                    move |cx| {
                                        model_play.update(cx, |m, cx| {
                                            m.player.update(cx, |p, cx| {
                                                if p.snapshot.shuffle {
                                                    p.toggle_shuffle(cx);
                                                }
                                            });
                                            let idx = first_playable(&songs_play);
                                            m.play_tracks(songs_play.as_ref().clone(), idx, cx);
                                        });
                                    },
                                ))
                                .child(pill_button(
                                    "daily-shuf-all",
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
                .flex_1()
                .min_h_0()
                .child(render_virtualized_track_list(
                    "daily-tracks",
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
        )
        .into_any_element()
}

pub fn render_recommended_page(
    model: &Entity<AppModel>,
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let m = model.read(cx);
    let home = m.home.read(cx);
    let rec = home.rec_playlists.clone();
    let shelves = home.song_shelves.clone();
    let shelf_pagers = home.shelf_pagers.clone();
    let art = Arc::clone(&m.services.art);
    let scroll = model.update(cx, |m, _| m.page_scroll_handle(&Route::RecommendedPlaylists));

    div()
        .id("recommended-page")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .px(px(40.0))
        .pt(px(12.0))
        .pb(px(48.0))
        .flex()
        .flex_col()
        .child(page_heading("今日为你推荐", "个性化推荐歌单与歌曲精选", palette))
        .when(!rec.is_empty(), |el| {
            el.child(section_title("推荐歌单", palette)).child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(20.0))
                    .children(rec.iter().map(|pl| playlist_card(model, pl, &art, palette))),
            )
        })
        .children(shelves.iter().enumerate().map(|(idx, shelf)| {
            let page_idx = shelf_pagers.get(idx).map_or(0, |p| p.page);
            render_song_shelf_section(model, idx, shelf, page_idx, palette, cx)
        }))
        .into_any_element()
}

pub fn render_song_shelf_detail_page(
    model: &Entity<AppModel>,
    index: usize,
    title: &str,
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let shelf = model
        .read(cx)
        .home
        .read(cx)
        .song_shelves
        .get(index)
        .cloned();
    let Some(shelf) = shelf else {
        return centered_message("暂无歌曲推荐", None, palette, None);
    };
    let tracks = Arc::new(shelf.tracks.clone());
    let route = Route::SongShelf {
        index,
        title: title.to_string(),
    };
    let list_handle = model.update(cx, |m, _| m.list_scroll_handle(&route));
    let model_play = model.clone();
    let tracks_play = Arc::clone(&tracks);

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
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(28.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text)
                        .child(shelf.title.clone()),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(palette.muted)
                        .child(format!("{} 首歌曲", tracks.len())),
                )
                .child(div().mt(px(6.0)).flex().child(pill_button(
                    "shelf-play-all",
                    Some(ICON_PLAY),
                    "播放全部",
                    palette.accent,
                    palette.on_accent,
                    move |cx| {
                        model_play.update(cx, |m, cx| {
                            let idx = first_playable(&tracks_play);
                            m.play_tracks(tracks_play.as_ref().clone(), idx, cx);
                        });
                    },
                ))),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .child(render_virtualized_track_list(
                    "shelf-detail-tracks",
                    model,
                    tracks,
                    0,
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
