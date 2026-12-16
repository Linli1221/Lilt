//! Pages: Playlist Plaza (`歌单广场`) and Top Charts (`排行榜`).

use std::sync::Arc;

use gpui::{
    AnyElement, App, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

use crate::components::cards::{
    centered_message, chart_card, page_heading, pill_button, playlist_card, section_title,
};
use crate::icons::{ICON_DOWN, ICON_GRID, icon};
use crate::state::home::{SQUARE_TAB_EDITORIAL_ID, SQUARE_TAB_RECOMMEND_ID};
use crate::state::{AppModel, Route, SquareTabKey};
use crate::theme::{Palette, radix_green};

pub fn render_charts_page(model: &Entity<AppModel>, palette: Palette, cx: &mut App) -> AnyElement {
    let m = model.read(cx);
    let home = m.home.read(cx);
    let charts = home.charts.clone();
    let loading = charts.is_empty() && home.loading;
    let err = home.error.clone();
    let art = Arc::clone(&m.services.art);
    let scroll = model.update(cx, |m, _| m.page_scroll_handle(&Route::TopCharts));

    if charts.is_empty() && !loading {
        let model_retry = model.clone();
        return centered_message(
            err.as_deref().unwrap_or("暂无榜单"),
            Some("重试"),
            palette,
            Some(Arc::new(move |cx| {
                model_retry.update(cx, |m, cx| m.home.update(cx, |h, cx| h.load_home(cx)));
            })),
        );
    }

    let official_end = charts.len().min(4);
    let official = &charts[..official_end];
    let rest = if charts.len() > 4 {
        &charts[4..]
    } else {
        &[]
    };

    div()
        .id("charts-page")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .px(px(40.0))
        .pt(px(12.0))
        .pb(px(48.0))
        .flex()
        .flex_col()
        .child(page_heading("排行榜", "每日更新", palette))
        .when(loading, |el| {
            el.child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.muted)
                    .child("正在加载排行榜…"),
            )
        })
        .when(!loading, |el| {
            el.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(18.0))
                    .children(official.iter().map(|pl| chart_card(model, pl, &art, palette))),
            )
            .when(!rest.is_empty(), |el| {
                el.child(section_title("全部榜单", palette)).child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(20.0))
                        .children(rest.iter().map(|pl| playlist_card(model, pl, &art, palette))),
                )
            })
        })
        .into_any_element()
}

pub fn render_square_page(model: &Entity<AppModel>, palette: Palette, cx: &mut App) -> AnyElement {
    let m = model.read(cx);
    let home = m.home.read(cx);
    let display_tabs = home.square_display_tabs();
    let sq = &home.square;
    let active_id = sq.active_id;
    let title_id = sq.title_id;
    let active_ai = sq.active_ai;
    let tags_open = sq.tags_open;
    let groups = sq.groups.clone();
    let sub_tags = sq
        .basics
        .get(&title_id)
        .map(|info| info.children.clone())
        .unwrap_or_default();

    let items = if active_id == SQUARE_TAB_EDITORIAL_ID {
        sq.feed_head.clone()
    } else if active_id <= 0 {
        sq.feed_items.clone()
    } else {
        sq.cats
            .peek(&SquareTabKey {
                id: active_id,
                ai: active_ai,
            })
            .map(|c| c.items.clone())
            .unwrap_or_default()
    };

    let (page_loading, page_more, page_err) = if active_id <= 0 {
        (
            sq.feed_page.loading,
            sq.feed_page.more && active_id != SQUARE_TAB_EDITORIAL_ID,
            sq.feed_page.error.clone(),
        )
    } else if let Some(cat) = sq.cats.peek(&SquareTabKey {
        id: active_id,
        ai: active_ai,
    }) {
        (cat.page.loading, cat.page.more, cat.page.error.clone())
    } else {
        (true, false, None)
    };

    let art = Arc::clone(&m.services.art);
    let scroll = model.update(cx, |m, _| m.page_scroll_handle(&Route::PlaylistPlaza));
    let model_all_tags = model.clone();
    let model_more = model.clone();

    div()
        .id("square-page")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .px(px(40.0))
        .pt(px(12.0))
        .pb(px(48.0))
        .flex()
        .flex_col()
        .relative()
        .child(page_heading("歌单广场", "", palette))
        // Tabs bar
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap(px(10.0))
                .mb(px(14.0))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.0))
                        .children(display_tabs.into_iter().map(|tab| {
                            let selected = if tab.id == SQUARE_TAB_RECOMMEND_ID {
                                active_id == SQUARE_TAB_RECOMMEND_ID
                            } else if tab.id == SQUARE_TAB_EDITORIAL_ID {
                                active_id == SQUARE_TAB_EDITORIAL_ID
                            } else {
                                active_id > 0 && title_id == tab.id
                            };
                            let tid = tab.id;
                            let tname = tab.name.clone();
                            let tai = tab.is_ai();
                            let model_tab = model.clone();

                            div()
                                .id(ElementId::Name(SharedString::from(format!("sq-tab-{tid}"))))
                                .h(px(30.0))
                                .px(px(13.0))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .bg(if selected {
                                    radix_green(palette.dark, 3)
                                } else {
                                    gpui::transparent_black()
                                })
                                .text_size(px(13.0))
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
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
                                    model_tab.update(cx, |m, cx| {
                                        m.home.update(cx, |h, cx| {
                                            let ai = if tid < 0 { false } else { tai };
                                            h.select_square_category(
                                                tid,
                                                tid,
                                                tname.clone(),
                                                ai,
                                                cx,
                                            );
                                        });
                                    });
                                })
                                .child(tab.name)
                        })),
                )
                .child(
                    div()
                        .id("sq-all-tags-btn")
                        .h(px(30.0))
                        .px(px(11.0))
                        .gap(px(5.0))
                        .rounded_full()
                        .border_1()
                        .border_color(palette.hairline)
                        .bg(if tags_open {
                            palette.press
                        } else {
                            gpui::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .text_color(if tags_open {
                            palette.text
                        } else {
                            palette.muted
                        })
                        .hover(|s| s.bg(palette.hover).text_color(palette.text))
                        .on_click(move |_, _, cx| {
                            model_all_tags.update(cx, |m, cx| {
                                m.home.update(cx, |h, cx| {
                                    h.square.tags_open = !h.square.tags_open;
                                    if h.square.tags_open {
                                        h.load_square_all_tags(cx);
                                    }
                                    cx.notify();
                                });
                            });
                        })
                        .child(icon(ICON_GRID, px(13.0), palette.muted))
                        .child("全部分类")
                        .child(icon(ICON_DOWN, px(11.0), palette.muted)),
                ),
        )
        // Sub-tags chips
        .when(active_id > 0 && !sub_tags.is_empty(), |el| {
            el.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .mb(px(16.0))
                    .children(sub_tags.into_iter().map(|ch| {
                        let selected = ch.id == active_id;
                        let cid = ch.id;
                        let cname = ch.name.clone();
                        let cai = active_ai || ch.is_ai();
                        let model_sub = model.clone();

                        div()
                            .id(ElementId::Name(SharedString::from(format!("sq-sub-{cid}"))))
                            .h(px(26.0))
                            .px(px(11.0))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .bg(if selected {
                                palette.hover
                            } else {
                                gpui::transparent_black()
                            })
                            .text_size(px(12.0))
                            .text_color(if selected {
                                palette.text
                            } else {
                                palette.muted
                            })
                            .hover(|s| s.bg(palette.hover).text_color(palette.text))
                            .on_click(move |_, _, cx| {
                                model_sub.update(cx, |m, cx| {
                                    m.home.update(cx, |h, cx| {
                                        h.select_square_category(
                                            cid,
                                            title_id,
                                            cname.clone(),
                                            cai,
                                            cx,
                                        );
                                    });
                                });
                            })
                            .child(ch.name)
                    })),
            )
        })
        // All Tags Popover
        .when(tags_open, |el| {
            el.child(
                div()
                    .id("sq-all-tags-popover")
                    .mb(px(18.0))
                    .p(px(16.0))
                    .rounded(px(14.0))
                    .bg(palette.popover.fill)
                    .border_1()
                    .border_color(palette.popover.edge)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .children(groups.into_iter().map(|g| {
                        div()
                            .flex()
                            .items_start()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .w(px(56.0))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.muted)
                                    .child(g.name),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(6.0))
                                    .children(g.tags.into_iter().map(|tag| {
                                        let tid = tag.id;
                                        let tname = tag.name.clone();
                                        let tai = tag.is_ai();
                                        let selected =
                                            active_id > 0 && (title_id == tid || active_id == tid);
                                        let model_tag = model.clone();
                                        div()
                                            .id(ElementId::Name(SharedString::from(format!(
                                                "sq-all-tag-{tid}"
                                            ))))
                                            .h(px(26.0))
                                            .px(px(10.0))
                                            .rounded_full()
                                            .flex()
                                            .items_center()
                                            .cursor_pointer()
                                            .bg(if selected {
                                                radix_green(palette.dark, 3)
                                            } else {
                                                gpui::transparent_black()
                                            })
                                            .text_size(px(12.5))
                                            .text_color(if selected {
                                                radix_green(palette.dark, 11)
                                            } else {
                                                palette.text
                                            })
                                            .hover(|s| s.bg(palette.hover))
                                            .on_click(move |_, _, cx| {
                                                model_tag.update(cx, |m, cx| {
                                                    m.home.update(cx, |h, cx| {
                                                        h.select_square_category(
                                                            tid,
                                                            tid,
                                                            tname.clone(),
                                                            tai,
                                                            cx,
                                                        );
                                                    });
                                                });
                                            })
                                            .child(tag.name)
                                    })),
                            )
                    })),
            )
        })
        // Grid or status
        .map(|el| {
            if items.is_empty() && page_loading {
                el.child(
                    div()
                        .py(px(40.0))
                        .text_size(px(13.0))
                        .text_color(palette.muted)
                        .child("正在加载歌单…"),
                )
            } else if items.is_empty() {
                el.child(
                    div()
                        .py(px(40.0))
                        .text_size(px(13.0))
                        .text_color(palette.muted)
                        .child(page_err.unwrap_or_else(|| "暂无歌单".into())),
                )
            } else {
                el.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(20.0))
                        .children(items.iter().map(|pl| playlist_card(model, pl, &art, palette))),
                )
                .when(page_more, |el| {
                    el.child(div().mt(px(24.0)).flex().justify_center().child(pill_button(
                        "sq-load-more",
                        None,
                        if page_loading { "正在加载…" } else { "加载更多" },
                        palette.hover,
                        palette.text,
                        move |cx| {
                            model_more.update(cx, |m, cx| {
                                m.home.update(cx, |h, cx| {
                                    if active_id <= 0 {
                                        h.load_more_square_feed(cx);
                                    } else {
                                        h.load_more_square_category(
                                            SquareTabKey {
                                                id: active_id,
                                                ai: active_ai,
                                            },
                                            cx,
                                        );
                                    }
                                });
                            });
                        },
                    )))
                })
            }
        })
        .into_any_element()
}
