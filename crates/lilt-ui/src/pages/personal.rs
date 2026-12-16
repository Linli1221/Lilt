//! Pages: Purchased (`已购音乐`), Personal Roam / FM (`电台`), and Search & Suggest (`搜索`).

use std::sync::Arc;

use gpui::{
    AnyElement, App, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use lilt_core::FmMode;

use crate::components::cards::{
    album_card, artist_card, centered_message, page_heading, pill_button, playlist_card,
    segmented_control,
};
use crate::components::cover::cover_fill;
use crate::components::track_list::render_virtualized_track_list;
use crate::icons::{
    ICON_HEART, ICON_HEART_FILL, ICON_NEXT, ICON_PAUSE, ICON_PLAY, ICON_RADIO, ICON_SEARCH,
    ICON_X, icon,
};
use crate::state::library::first_playable;
use crate::state::search::SearchKey;
use crate::state::{AppModel, PurchasedTab, Route, SearchTab};
use crate::theme::{Palette, radix_green, radix_paper, radix_red, radix_sage};

pub fn render_purchased_page(
    model: &Entity<AppModel>,
    tab: PurchasedTab,
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let m = model.read(cx);
    let signed_in = m.account.read(cx).profile.is_some();
    if !signed_in {
        let model_login = model.clone();
        return centered_message(
            "登录后查看已购音乐",
            Some("登录 QQ 音乐"),
            palette,
            Some(Arc::new(move |cx| {
                model_login.update(cx, |m, cx| {
                    m.account.update(cx, |acc, cx| acc.open_login(false, cx));
                    cx.notify();
                });
            })),
        );
    }

    let lib = m.library.read(cx);
    let data = match tab {
        PurchasedTab::Albums => lib.purchased_albums.clone(),
        PurchasedTab::Songs => lib.purchased_songs.clone(),
    };
    let art = Arc::clone(&m.services.art);
    let model_seg = model.clone();
    let model_more = model.clone();
    let model_play = model.clone();
    let songs_arc = Arc::new(data.songs.clone());
    let songs_play = Arc::clone(&songs_arc);
    let list_handle = model.update(cx, |m, _| m.list_scroll_handle(&Route::Purchased { tab }));
    let scroll = model.update(cx, |m, _| m.page_scroll_handle(&Route::Purchased { tab }));

    let header = div()
        .px(px(12.0))
        .pb(px(18.0))
        .flex()
        .flex_col()
        .child(page_heading("已购音乐", "", palette))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(segmented_control(
                    "purchased-tabs",
                    &["专辑", "单曲"],
                    if tab == PurchasedTab::Albums { 0 } else { 1 },
                    palette,
                    move |idx, cx| {
                        let next_tab = if idx == 0 {
                            PurchasedTab::Albums
                        } else {
                            PurchasedTab::Songs
                        };
                        model_seg.update(cx, |m, cx| {
                            m.replace_route_tab(Route::Purchased { tab: next_tab }, cx);
                        });
                    },
                ))
                .when(tab == PurchasedTab::Songs && !songs_arc.is_empty(), |el| {
                    el.child(pill_button(
                        "purchased-play-all",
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
                }),
        );

    if tab == PurchasedTab::Songs {
        return div()
            .size_full()
            .flex()
            .flex_col()
            .px(px(28.0))
            .pt(px(12.0))
            .child(header)
            .child(div().flex_1().min_h_0().map(|el| {
                if data.songs.is_empty() && data.page.loading {
                    el.child(centered_message("正在加载已购单曲…", None, palette, None))
                } else if data.songs.is_empty() {
                    el.child(centered_message("暂无已购单曲", None, palette, None))
                } else {
                    el.child(render_virtualized_track_list(
                        "purchased-songs-list",
                        model,
                        songs_arc,
                        0,
                        true,
                        true,
                        false,
                        list_handle,
                        palette,
                        cx,
                    ))
                }
            }))
            .into_any_element();
    }

    div()
        .id("purchased-albums-page")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .px(px(28.0))
        .pt(px(12.0))
        .pb(px(48.0))
        .flex()
        .flex_col()
        .child(header)
        .map(|el| {
            if data.albums.is_empty() && data.page.loading {
                el.child(
                    div()
                        .px(px(12.0))
                        .py(px(32.0))
                        .text_size(px(13.0))
                        .text_color(palette.muted)
                        .child("正在加载已购专辑…"),
                )
            } else if data.albums.is_empty() {
                el.child(
                    div()
                        .px(px(12.0))
                        .py(px(32.0))
                        .text_size(px(13.0))
                        .text_color(palette.muted)
                        .child("暂无已购专辑"),
                )
            } else {
                el.child(
                    div()
                        .px(px(12.0))
                        .flex()
                        .flex_wrap()
                        .gap(px(20.0))
                        .children(
                            data.albums
                                .iter()
                                .map(|al| album_card(model, al, &art, true, palette)),
                        ),
                )
                .when(data.page.more, |el| {
                    el.child(div().mt(px(24.0)).flex().justify_center().child(pill_button(
                        "purchased-more",
                        None,
                        if data.page.loading {
                            "正在加载…"
                        } else {
                            "加载更多"
                        },
                        palette.hover,
                        palette.text,
                        move |cx| {
                            model_more.update(cx, |m, cx| {
                                m.library.update(cx, |lib, cx| {
                                    lib.load_purchased(PurchasedTab::Albums, false, cx)
                                });
                            });
                        },
                    )))
                })
            }
        })
        .into_any_element()
}

pub fn render_fm_page(model: &Entity<AppModel>, palette: Palette, cx: &mut App) -> AnyElement {
    let (_is_fm, current, playing, starting, fm_mode, next_cover, art, liked) = {
        let m = model.read(cx);
        let player = m.player.read(cx);
        let acc = m.account.read(cx);
        let snap = &player.snapshot;
        let is_fm = snap.radio.starts_with("fm:");
        let current = if is_fm { snap.current.clone() } else { None };
        let playing = is_fm && snap.playing;
        let starting = player.radio_starting;
        let fm_mode = player.fm_mode;
        let art = Arc::clone(&m.services.art);
        let liked = current.as_ref().is_some_and(|t| acc.is_liked(t.id));
        let next_cover = if is_fm {
            snap.at
                .and_then(|at| snap.order.get(at + 1))
                .and_then(|&idx| snap.queue.get(idx))
                .map(|t| t.album.pic_url.clone())
        } else {
            None
        };
        (
            is_fm,
            current,
            playing,
            starting,
            fm_mode,
            next_cover,
            art,
            liked,
        )
    };
    let scroll = model.update(cx, |m, _| m.page_scroll_handle(&Route::PersonalRoam));

    let model_mode = model.clone();
    let model_start = model.clone();
    let model_play = model.clone();
    let model_next = model.clone();
    let model_like = model.clone();
    let model_exit = model.clone();

    div()
        .id("fm-page")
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
                .items_end()
                .justify_between()
                .child(page_heading("电台", "无尽推荐", palette))
                .child(div().mb(px(18.0)).child(segmented_control(
                    "fm-modes",
                    &["推荐", "熟悉", "探索"],
                    match fm_mode {
                        FmMode::Default => 0,
                        FmMode::Familiar => 1,
                        FmMode::Explore => 2,
                    },
                    palette,
                    move |idx, cx| {
                        let next = match idx {
                            1 => FmMode::Familiar,
                            2 => FmMode::Explore,
                            _ => FmMode::Default,
                        };
                        model_mode.update(cx, |m, cx| {
                            m.player.update(cx, |p, cx| {
                                p.fm_mode = next;
                                if p.snapshot.radio.starts_with("fm:") {
                                    p.start_personal_fm(cx);
                                } else {
                                    cx.notify();
                                }
                            });
                        });
                    },
                ))),
        )
        .child(
            div()
                .h(px(320.0))
                .w_full()
                .rounded(px(24.0))
                .bg(radix_green(true, 4))
                .shadow_lg()
                .px(px(40.0))
                .flex()
                .items_center()
                .gap(px(40.0))
                .child(
                    div()
                        .w(px(250.0))
                        .h(px(232.0))
                        .relative()
                        .flex_none()
                        .when_some(next_cover, |el, url| {
                            el.child(
                                div()
                                    .absolute()
                                    .top(px(16.0))
                                    .left(px(36.0))
                                    .w(px(200.0))
                                    .h(px(200.0))
                                    .rounded(px(14.0))
                                    .opacity(0.55)
                                    .child(cover_fill(&art, &url, 400, px(14.0), false, palette)),
                            )
                        })
                        .child(
                            div()
                                .w(px(232.0))
                                .h(px(232.0))
                                .rounded(px(16.0))
                                .bg(radix_paper().opacity(0.12))
                                .shadow_xl()
                                .flex()
                                .items_center()
                                .justify_center()
                                .map(|el| {
                                    if let Some(ref tr) = current {
                                        el.child(cover_fill(
                                            &art,
                                            &tr.album.pic_url,
                                            600,
                                            px(16.0),
                                            true,
                                            palette,
                                        ))
                                    } else {
                                        el.child(icon(
                                            ICON_RADIO,
                                            px(64.0),
                                            radix_paper().opacity(0.85),
                                        ))
                                    }
                                }),
                        ),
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
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(icon(ICON_RADIO, px(14.0), radix_paper().opacity(0.75)))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(radix_paper().opacity(0.75))
                                        .child("私人漫游电台"),
                                ),
                        )
                        .map(|el| {
                            let Some(ref tr) = current else {
                                return el
                                    .child(
                                        div()
                                            .text_size(px(30.0))
                                            .font_weight(FontWeight::EXTRA_BOLD)
                                            .text_color(radix_paper())
                                            .child("听见更多好音乐"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .text_color(radix_paper().opacity(0.75))
                                            .child("根据你的口味，一首接一首，不停推荐"),
                                    )
                                    .child(div().mt(px(14.0)).flex().child(pill_button(
                                        "fm-start",
                                        Some(ICON_PLAY),
                                        if starting { "正在调频…" } else { "开始收听" },
                                        radix_paper(),
                                        radix_sage(false, 12),
                                        move |cx| {
                                            model_start.update(cx, |m, cx| {
                                                m.player
                                                    .update(cx, |p, cx| p.start_personal_fm(cx));
                                            });
                                        },
                                    )));
                            };

                            let tr_like = tr.clone();
                            el.child(
                                div()
                                    .text_size(px(30.0))
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(radix_paper())
                                    .line_clamp(2)
                                    .child(tr.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .text_color(radix_paper().opacity(0.75))
                                    .truncate()
                                    .child(format!("{} — {}", tr.artist_names(), tr.album.name)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(14.0))
                                    .mt(px(16.0))
                                    .child(
                                        div()
                                            .id("fm-like")
                                            .w(px(38.0))
                                            .h(px(38.0))
                                            .rounded_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .hover(|s| s.bg(radix_paper().opacity(0.14)))
                                            .on_click(move |_, _, cx| {
                                                model_like.update(cx, |m, cx| {
                                                    m.account.update(cx, |acc, cx| {
                                                        acc.toggle_like_track(&tr_like, cx);
                                                    });
                                                });
                                            })
                                            .child(icon(
                                                if liked { ICON_HEART_FILL } else { ICON_HEART },
                                                px(20.0),
                                                if liked {
                                                    radix_red(true, 9)
                                                } else {
                                                    radix_paper().opacity(0.85)
                                                },
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("fm-play-pause")
                                            .w(px(56.0))
                                            .h(px(56.0))
                                            .rounded_full()
                                            .bg(radix_paper())
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                model_play.update(cx, |m, cx| {
                                                    m.player
                                                        .update(cx, |p, cx| p.toggle_play(cx));
                                                });
                                            })
                                            .child(icon(
                                                if playing { ICON_PAUSE } else { ICON_PLAY },
                                                px(22.0),
                                                radix_sage(false, 12),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("fm-next")
                                            .w(px(38.0))
                                            .h(px(38.0))
                                            .rounded_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .hover(|s| s.bg(radix_paper().opacity(0.14)))
                                            .on_click(move |_, _, cx| {
                                                model_next.update(cx, |m, cx| {
                                                    m.player.update(cx, |p, cx| p.next(cx));
                                                });
                                            })
                                            .child(icon(
                                                ICON_NEXT,
                                                px(20.0),
                                                radix_paper().opacity(0.85),
                                            )),
                                    )
                                    .child(pill_button(
                                        "fm-exit",
                                        None,
                                        "退出电台",
                                        radix_paper().opacity(0.16),
                                        radix_paper(),
                                        move |cx| {
                                            model_exit.update(cx, |m, cx| {
                                                m.player.update(cx, |p, cx| p.exit_radio(cx));
                                            });
                                        },
                                    )),
                            )
                        }),
                ),
        )
        .into_any_element()
}

pub fn render_search_page(
    model: &Entity<AppModel>,
    query: &str,
    tab: SearchTab,
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let (search_history, suggest_open, suggest_q, suggest_items) = {
        let m = model.read(cx);
        let search = m.search.read(cx);
        let history = m.settings.read(cx).settings.search_history.clone();
        let suggest_open = search.suggestions.popup_open && !search.draft_query.trim().is_empty();
        let suggest_q = search.draft_query.trim().to_string();
        let suggest_items = search.suggestions.items.clone();
        (history, suggest_open, suggest_q, suggest_items)
    };

    let body = if query.trim().is_empty() {
        render_search_empty_home(model, &search_history, palette, cx)
    } else {
        render_search_results(model, query, tab, palette, cx)
    };

    div()
        .size_full()
        .relative()
        .flex()
        .flex_col()
        .child(body)
        // Search Suggestions Dropdown
        .when(suggest_open, |el| {
            let model_q = model.clone();
            let sq = suggest_q.clone();
            el.child(
                div()
                    .id("search-suggest-popup")
                    .absolute()
                    .top(px(6.0))
                    .left(px(16.0))
                    .w(px(400.0))
                    .p(px(6.0))
                    .rounded(px(12.0))
                    .bg(palette.popover.fill)
                    .border_1()
                    .border_color(palette.popover.edge)
                    .shadow_xl()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .id("suggest-direct-q")
                            .h(px(36.0))
                            .px(px(10.0))
                            .gap(px(10.0))
                            .rounded(px(7.0))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.hover))
                            .on_click(move |_, _, cx| {
                                model_q.update(cx, |m, cx| m.submit_search(sq.clone(), cx));
                            })
                            .child(icon(ICON_SEARCH, px(13.0), palette.muted))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text)
                                    .truncate()
                                    .child(format!("搜索“{suggest_q}”")),
                            ),
                    )
                    .children(suggest_items.into_iter().enumerate().map(|(i, sg)| {
                        let model_sg = model.clone();
                        let q_mem = suggest_q.clone();
                        div()
                            .id(ElementId::Name(SharedString::from(format!("sg-item-{i}"))))
                            .min_h(px(36.0))
                            .px(px(10.0))
                            .py(px(4.0))
                            .gap(px(10.0))
                            .rounded(px(7.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.hover))
                            .on_click(move |_, _, cx| {
                                model_sg.update(cx, |m, cx| {
                                    m.settings.update(cx, |s, _| s.remember_search(&q_mem));
                                    m.search.update(cx, |s, cx| s.dismiss_suggestions(cx));
                                    if let Route::Search { ref query, .. } = sg.target {
                                        let query_str = query.clone();
                                        m.submit_search(query_str.clone(), cx);
                                        if let Some(ref tr) = sg.track {
                                            let tr_c = tr.clone();
                                            m.search.update(cx, |s, cx| {
                                                s.pin_suggested_track(&query_str, tr_c, cx)
                                            });
                                        }
                                    } else {
                                        m.open_route(sg.target.clone(), cx);
                                    }
                                });
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(palette.text)
                                            .truncate()
                                            .child(sg.name),
                                    )
                                    .when(!sg.detail.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(palette.muted)
                                                .truncate()
                                                .child(sg.detail),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(palette.faint)
                                    .child(sg.kind_label),
                            )
                    })),
            )
        })
        .into_any_element()
}

fn render_search_empty_home(
    model: &Entity<AppModel>,
    history: &[String],
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let hot = model.read(cx).search.read(cx).hot.items.clone();
    let scroll = model.update(cx, |m, _| {
        m.page_scroll_handle(&Route::Search {
            query: String::new(),
            tab: SearchTab::Overview,
        })
    });
    let model_clear = model.clone();

    div()
        .id("search-empty-home")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .px(px(40.0))
        .pt(px(16.0))
        .pb(px(48.0))
        .flex()
        .gap(px(36.0))
        .when(!history.is_empty(), |el| {
            el.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .h(px(42.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(18.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text)
                                    .child("最近搜索"),
                            )
                            .child(
                                div()
                                    .id("clear-search-history")
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .text_size(px(13.0))
                                    .text_color(palette.muted)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(palette.hover).text_color(palette.text))
                                    .on_click(move |_, _, cx| {
                                        model_clear.update(cx, |m, cx| {
                                            m.settings
                                                .update(cx, |s, cx| s.clear_search_history(cx));
                                            cx.notify();
                                        });
                                    })
                                    .child("清空"),
                            ),
                    )
                    .children(history.iter().enumerate().map(|(i, term)| {
                        let q_click = term.clone();
                        let model_go = model.clone();
                        let model_del = model.clone();
                        div()
                            .h(px(40.0))
                            .px(px(8.0))
                            .rounded(px(8.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .hover(|s| s.bg(palette.hover))
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!("hist-{i}"))))
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        model_go.update(cx, |m, cx| {
                                            m.submit_search(q_click.clone(), cx);
                                        });
                                    })
                                    .child(icon(ICON_SEARCH, px(14.0), palette.muted))
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .text_color(palette.text)
                                            .truncate()
                                            .child(term.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!("hist-del-{i}"))))
                                    .w(px(26.0))
                                    .h(px(26.0))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(palette.press))
                                    .on_click(move |_, _, cx| {
                                        model_del.update(cx, |m, cx| {
                                            m.settings.update(cx, |s, cx| {
                                                s.remove_search_history_at(i, cx)
                                            });
                                            cx.notify();
                                        });
                                    })
                                    .child(icon(ICON_X, px(12.0), palette.muted)),
                            )
                    })),
            )
        })
        .when(!hot.is_empty(), |el| {
            el.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .h(px(42.0))
                            .flex()
                            .items_center()
                            .text_size(px(18.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text)
                            .child("热门搜索"),
                    )
                    .children(hot.into_iter().take(20).enumerate().map(|(i, item)| {
                        let rank = i + 1;
                        let q_hot = item.query.clone();
                        let model_hot = model.clone();
                        div()
                            .id(ElementId::Name(SharedString::from(format!("hot-{i}"))))
                            .h(px(40.0))
                            .px(px(10.0))
                            .gap(px(10.0))
                            .rounded(px(8.0))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.hover))
                            .on_click(move |_, _, cx| {
                                model_hot.update(cx, |m, cx| m.submit_search(q_hot.clone(), cx));
                            })
                            .child(
                                div()
                                    .w(px(20.0))
                                    .text_size(px(13.0))
                                    .font_weight(if rank <= 3 {
                                        FontWeight::BOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if rank <= 3 {
                                        palette.accent
                                    } else {
                                        palette.faint
                                    })
                                    .text_center()
                                    .child(format!("{rank}")),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(14.0))
                                    .text_color(palette.text)
                                    .truncate()
                                    .child(item.query),
                            )
                    })),
            )
        })
        .into_any_element()
}

fn render_search_results(
    model: &Entity<AppModel>,
    query: &str,
    tab: SearchTab,
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let tabs = [
        SearchTab::Overview,
        SearchTab::Songs,
        SearchTab::Artists,
        SearchTab::Albums,
        SearchTab::Playlists,
        SearchTab::Mine,
    ];
    let q_owned = query.to_string();
    let header_tabs = div()
        .px(px(40.0))
        .py(px(8.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .border_b_1()
        .border_color(palette.hairline)
        .children(tabs.into_iter().map(|t| {
            let selected = t == tab;
            let model_t = model.clone();
            let q_c = q_owned.clone();
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "search-tab-{t:?}"
                ))))
                .px(px(13.0))
                .py(px(6.0))
                .rounded_full()
                .cursor_pointer()
                .bg(if selected {
                    palette.accent.opacity(0.12)
                } else {
                    gpui::transparent_black()
                })
                .text_size(px(13.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if selected {
                    radix_green(palette.dark, 11)
                } else {
                    palette.muted
                })
                .hover(move |s| {
                    if selected {
                        s
                    } else {
                        s.bg(palette.hover).text_color(palette.text)
                    }
                })
                .on_click(move |_, _, cx| {
                    model_t.update(cx, |m, cx| {
                        m.replace_route_tab(
                            Route::Search {
                                query: q_c.clone(),
                                tab: t,
                            },
                            cx,
                        );
                    });
                })
                .child(t.label())
        }));

    let m = model.read(cx);
    let art = Arc::clone(&m.services.art);
    let search = m.search.read(cx);
    let lookup_tab = if tab == SearchTab::Overview {
        SearchTab::Songs
    } else {
        tab
    };
    let data = search
        .searches
        .peek(&SearchKey {
            query: q_owned.clone(),
            tab: lookup_tab,
        })
        .cloned();
    let mine_data = search
        .searches
        .peek(&SearchKey {
            query: q_owned.clone(),
            tab: SearchTab::Mine,
        })
        .cloned();

    let Some(data) = data else {
        return div()
            .size_full()
            .flex()
            .flex_col()
            .child(header_tabs)
            .child(centered_message("正在搜索…", None, palette, None))
            .into_any_element();
    };

    if tab == SearchTab::Songs || tab == SearchTab::Mine {
        if !data.page.loaded && data.page.loading && data.pinned.is_none() {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(header_tabs)
                .child(centered_message("正在搜索…", None, palette, None))
                .into_any_element();
        }
        let tracks = Arc::new(data.display_songs());
        if tracks.is_empty() {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(header_tabs)
                .child(centered_message(
                    data.page.error.as_deref().unwrap_or("没有找到相关结果"),
                    None,
                    palette,
                    None,
                ))
                .into_any_element();
        }
        let list_handle = model.update(cx, |m, _| {
            m.list_scroll_handle(&Route::Search {
                query: q_owned.clone(),
                tab,
            })
        });
        let model_more = model.clone();
        let q_more = q_owned.clone();

        return div()
            .size_full()
            .flex()
            .flex_col()
            .child(header_tabs)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px(px(28.0))
                    .child(render_virtualized_track_list(
                        "search-songs-list",
                        model,
                        tracks,
                        0,
                        true,
                        true,
                        true,
                        list_handle,
                        palette,
                        cx,
                    )),
            )
            .when(data.page.more, |el| {
                el.child(div().py(px(8.0)).flex().justify_center().child(pill_button(
                    "search-songs-more",
                    None,
                    if data.page.loading {
                        "正在加载…"
                    } else {
                        "加载更多"
                    },
                    palette.hover,
                    palette.text,
                    move |cx| {
                        model_more.update(cx, |m, cx| {
                            m.search.update(cx, |s, cx| {
                                s.load_more_results(&q_more, tab, cx);
                            });
                        });
                    },
                )))
            })
            .into_any_element();
    }

    let scroll = model.update(cx, |m, _| {
        m.page_scroll_handle(&Route::Search {
            query: q_owned.clone(),
            tab,
        })
    });
    let model_more = model.clone();
    let q_more = q_owned.clone();

    div()
        .size_full()
        .flex()
        .flex_col()
        .child(header_tabs)
        .child(
            div()
                .id("search-scroll-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .px(px(40.0))
                .py(px(16.0))
                .flex()
                .flex_col()
                .gap(px(16.0))
                .map(|el| match tab {
                    SearchTab::Overview => {
                        let top_songs = Arc::new(
                            data.res
                                .songs
                                .iter()
                                .take(5)
                                .cloned()
                                .collect::<Vec<_>>(),
                        );
                        let model_more_songs = model.clone();
                        let q_ms = q_owned.clone();
                        el.when(!top_songs.is_empty(), |el| {
                            let h = model.update(cx, |m, _| {
                                m.list_scroll_handle(&Route::Search {
                                    query: q_owned.clone(),
                                    tab: SearchTab::Overview,
                                })
                            });
                            el.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(18.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(palette.text)
                                            .child("单曲"),
                                    )
                                    .child(
                                        div()
                                            .id("ov-all-songs")
                                            .text_size(px(13.0))
                                            .text_color(palette.muted)
                                            .cursor_pointer()
                                            .hover(|s| s.text_color(palette.text))
                                            .on_click(move |_, _, cx| {
                                                model_more_songs.update(cx, |m, cx| {
                                                    m.replace_route_tab(
                                                        Route::Search {
                                                            query: q_ms.clone(),
                                                            tab: SearchTab::Songs,
                                                        },
                                                        cx,
                                                    );
                                                });
                                            })
                                            .child("查看全部 ›"),
                                    ),
                            )
                            .child(div().h(px((top_songs.len() as f32) * 54.0 + 4.0)).child(
                                render_virtualized_track_list(
                                    "ov-songs",
                                    model,
                                    top_songs,
                                    0,
                                    true,
                                    true,
                                    true,
                                    h,
                                    palette,
                                    cx,
                                ),
                            ))
                        })
                        .when_some(mine_data.filter(|md| !md.res.songs.is_empty()), |el, md| {
                            let top_mine = Arc::new(
                                md.res.songs.iter().take(3).cloned().collect::<Vec<_>>(),
                            );
                            let h_mine = gpui::UniformListScrollHandle::new();
                            el.child(
                                div()
                                    .text_size(px(18.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text)
                                    .child("我的歌单"),
                            )
                            .child(div().h(px((top_mine.len() as f32) * 54.0 + 4.0)).child(
                                render_virtualized_track_list(
                                    "ov-mine",
                                    model,
                                    top_mine,
                                    0,
                                    true,
                                    true,
                                    true,
                                    h_mine,
                                    palette,
                                    cx,
                                ),
                            ))
                        })
                    }
                    SearchTab::Artists => el.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(20.0))
                            .children(
                                data.res
                                    .artists
                                    .iter()
                                    .map(|ar| artist_card(model, ar, &art, palette)),
                            ),
                    ),
                    SearchTab::Albums => el.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(20.0))
                            .children(
                                data.res
                                    .albums
                                    .iter()
                                    .map(|al| album_card(model, al, &art, true, palette)),
                            ),
                    ),
                    SearchTab::Playlists => el.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(20.0))
                            .children(
                                data.res
                                    .playlists
                                    .iter()
                                    .map(|pl| playlist_card(model, pl, &art, palette)),
                            ),
                    ),
                    SearchTab::Songs | SearchTab::Mine => el,
                })
                .when(data.page.more && tab != SearchTab::Overview, |el| {
                    el.child(div().mt(px(12.0)).flex().justify_center().child(pill_button(
                        "search-tab-more",
                        None,
                        if data.page.loading {
                            "正在加载…"
                        } else {
                            "加载更多"
                        },
                        palette.hover,
                        palette.text,
                        move |cx| {
                            model_more.update(cx, |m, cx| {
                                m.search.update(cx, |s, cx| {
                                    s.load_more_results(&q_more, tab, cx);
                                });
                            });
                        },
                    )))
                }),
        )
        .into_any_element()
}
