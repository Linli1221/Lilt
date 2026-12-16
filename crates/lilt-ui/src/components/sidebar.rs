//! Fixed 232px sidebar with navigation, collapsible playlist groups, settings, and account menu.

use gpui::{
    AnyElement, App, ElementId, Entity, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, WindowControlArea, div,
    prelude::FluentBuilder, px,
};
use lilt_core::{Playlist, UpdateState};

use crate::components::cover::cover_box;
use crate::icons::{
    ICON_CHARTS, ICON_DOWN, ICON_FORWARD, ICON_HOME, ICON_PLUS, ICON_PURCHASED, ICON_RADIO,
    ICON_SEARCH, ICON_SETTINGS, ICON_SIGN_OUT, ICON_UP_DOWN, ICON_USER, icon,
};
use crate::state::{AppModel, PurchasedTab, Route};
use crate::theme::{Palette, SidebarPalette};

pub const SIDEBAR_WIDTH: f32 = 232.0;

pub fn render_sidebar(
    model: &Entity<AppModel>,
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let m = model.read(cx);
    let acc = m.account.read(cx);
    let settings = m.settings.read(cx);
    let sp = palette.sidebar_colors(&settings.settings.sidebar_material);
    let root_route = m.root_route().clone();
    let np_open = m.player.read(cx).now_playing_open;
    let mine = acc.mine.clone();
    let saved = acc.saved.clone();
    let profile = acc.profile.clone();
    let restore = acc.restore.clone();
    let mine_collapsed = m.mine_collapsed;
    let saved_collapsed = m.saved_collapsed;
    let account_menu_open = m.account_menu_open;
    let update_available = matches!(
        settings.update_state,
        UpdateState::Available | UpdateState::Ready
    );
    let nav_scroll = m.nav_scroll.clone();

    let sidebar_bg = if settings.settings.sidebar_material == "solid" {
        crate::theme::radix_gray(palette.dark, 3)
    } else {
        palette.sidebar
    };

    div()
        .id("sidebar")
        .w(px(SIDEBAR_WIDTH))
        .h_full()
        .flex_none()
        .flex()
        .flex_col()
        .bg(sidebar_bg)
        .border_r_1()
        .border_color(sp.divider)
        .pt(px(14.0))
        .pb(px(14.0))
        .px(px(14.0))
        .gap(px(4.0))
        // Top drag strip for window dragging inside sidebar top margin
        .child(
            div()
                .h(px(10.0))
                .w_full()
                .window_control_area(WindowControlArea::Drag),
        )
        // Scrollable nav list
        .child(
            div()
                .id("sidebar-nav")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&nav_scroll)
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(nav_item(
                    "nav-home",
                    ICON_HOME,
                    "首页",
                    matches!(root_route, Route::Home) && !np_open,
                    palette,
                    sp,
                    {
                        let model = model.clone();
                        move |cx| {
                            model.update(cx, |m, cx| m.switch_root(Route::Home, cx));
                        }
                    },
                ))
                .child(nav_item(
                    "nav-search",
                    ICON_SEARCH,
                    "搜索",
                    matches!(root_route, Route::Search { .. }) && !np_open,
                    palette,
                    sp,
                    {
                        let model = model.clone();
                        move |cx| {
                            model.update(cx, |m, cx| {
                                let q = m.search.read(cx).submitted_query.clone();
                                let tab = m.search.read(cx).active_tab;
                                m.switch_root(Route::Search { query: q, tab }, cx);
                            });
                        }
                    },
                ))
                .child(nav_item(
                    "nav-fm",
                    ICON_RADIO,
                    "电台",
                    matches!(root_route, Route::PersonalRoam) && !np_open,
                    palette,
                    sp,
                    {
                        let model = model.clone();
                        move |cx| {
                            model.update(cx, |m, cx| m.switch_root(Route::PersonalRoam, cx));
                        }
                    },
                ))
                .child(nav_item(
                    "nav-charts",
                    ICON_CHARTS,
                    "排行榜",
                    matches!(root_route, Route::TopCharts) && !np_open,
                    palette,
                    sp,
                    {
                        let model = model.clone();
                        move |cx| {
                            model.update(cx, |m, cx| m.switch_root(Route::TopCharts, cx));
                        }
                    },
                ))
                .child(nav_item(
                    "nav-purchased",
                    ICON_PURCHASED,
                    "已购音乐",
                    matches!(root_route, Route::Purchased { .. }) && !np_open,
                    palette,
                    sp,
                    {
                        let model = model.clone();
                        move |cx| {
                            model.update(cx, |m, cx| {
                                m.switch_root(
                                    Route::Purchased {
                                        tab: PurchasedTab::Albums,
                                    },
                                    cx,
                                )
                            });
                        }
                    },
                ))
                .when(!mine.is_empty(), |el| {
                    el.child(playlist_group(
                        model,
                        "我的歌单",
                        &mine,
                        true,
                        mine_collapsed,
                        &root_route,
                        np_open,
                        palette,
                        sp,
                        cx,
                    ))
                })
                .when(!saved.is_empty(), |el| {
                    el.child(playlist_group(
                        model,
                        "收藏的歌单",
                        &saved,
                        false,
                        saved_collapsed,
                        &root_route,
                        np_open,
                        palette,
                        sp,
                        cx,
                    ))
                }),
        )
        // Settings row
        .child(
            div()
                .flex()
                .items_center()
                .w_full()
                .h(px(34.0))
                .relative()
                .child(nav_item(
                    "nav-settings",
                    ICON_SETTINGS,
                    "设置",
                    matches!(root_route, Route::Settings) && !np_open,
                    palette,
                    sp,
                    {
                        let model = model.clone();
                        move |cx| {
                            model.update(cx, |m, cx| m.switch_root(Route::Settings, cx));
                        }
                    },
                ))
                .when(update_available, |el| {
                    el.child(
                        div()
                            .w(px(7.0))
                            .h(px(7.0))
                            .rounded_full()
                            .bg(palette.accent)
                            .mr(px(8.0)),
                    )
                }),
        )
        // Account row + upward menu popover
        .child(render_account_row(
            model,
            profile.as_ref(),
            &restore,
            account_menu_open,
            palette,
            sp,
            cx,
        ))
        .into_any_element()
}

fn nav_item(
    id: &'static str,
    svg_bytes: &'static [u8],
    label: &'static str,
    selected: bool,
    palette: Palette,
    sp: SidebarPalette,
    on_click: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    let icon_color = if selected {
        palette.accent
    } else {
        palette.muted
    };
    let text_color = if selected {
        palette.text
    } else {
        palette.muted
    };
    let bg = if selected {
        sp.selected_bg
    } else {
        gpui::transparent_black()
    };

    div()
        .id(id)
        .h(px(34.0))
        .w_full()
        .px(px(9.0))
        .gap(px(10.0))
        .rounded(px(8.0))
        .flex()
        .items_center()
        .cursor_pointer()
        .bg(bg)
        .text_color(text_color)
        .hover(move |s| {
            if selected {
                s
            } else {
                s.bg(sp.hover_fill).text_color(palette.text)
            }
        })
        .on_click(move |_, _, cx| on_click(cx))
        .child(icon(svg_bytes, px(17.0), icon_color))
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .truncate()
                .child(label),
        )
}

#[allow(clippy::too_many_arguments)]
fn playlist_group(
    model: &Entity<AppModel>,
    title: &'static str,
    lists: &[Playlist],
    is_mine: bool,
    collapsed: bool,
    root_route: &Route,
    np_open: bool,
    palette: Palette,
    sp: SidebarPalette,
    cx: &App,
) -> impl IntoElement {
    let model_toggle = model.clone();
    let model_new = model.clone();
    let art = &model.read(cx).services.art;

    div()
        .flex()
        .flex_col()
        .mt(px(12.0))
        .gap(px(2.0))
        .child(
            div()
                .flex()
                .items_center()
                .px(px(6.0))
                .mb(px(4.0))
                .child(
                    div()
                        .id(SharedString::from(format!("toggle-{title}")))
                        .flex_1()
                        .h(px(26.0))
                        .px(px(4.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .text_color(palette.faint)
                        .hover(|s| s.text_color(palette.text))
                        .on_click(move |_, _, cx| {
                            model_toggle.update(cx, |m, cx| {
                                if is_mine {
                                    m.mine_collapsed = !m.mine_collapsed;
                                } else {
                                    m.saved_collapsed = !m.saved_collapsed;
                                }
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(11.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(icon(
                            if collapsed { ICON_FORWARD } else { ICON_DOWN },
                            px(12.0),
                            palette.faint,
                        )),
                )
                .when(is_mine, |el| {
                    el.child(
                        div()
                            .id("new-playlist-btn")
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(sp.hover_fill))
                            .on_click(move |_, _, cx| {
                                model_new.update(cx, |m, cx| m.open_new_playlist_dialog(None, cx));
                            })
                            .child(icon(ICON_PLUS, px(13.0), palette.faint)),
                    )
                }),
        )
        .when(!collapsed, |el| {
            el.children(lists.iter().map(|pl| {
                let pl_id = pl.id;
                let pl_name = pl.name.clone();
                let special_type = pl.special_type;
                let selected =
                    matches!(root_route, Route::Playlist { id, .. } if *id == pl_id) && !np_open;
                let bg = if selected {
                    sp.selected_bg
                } else {
                    gpui::transparent_black()
                };
                let text_color = if selected {
                    palette.text
                } else {
                    palette.muted
                };
                let model_click = model.clone();
                let model_rclick = model.clone();
                let pl_name_r = pl_name.clone();

                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "sidebar-pl-{pl_id}"
                    ))))
                    .h(px(34.0))
                    .w_full()
                    .px(px(7.0))
                    .gap(px(10.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .bg(bg)
                    .text_color(text_color)
                    .hover(move |s| {
                        if selected {
                            s
                        } else {
                            s.bg(sp.hover_fill).text_color(palette.text)
                        }
                    })
                    .on_click(move |_, _, cx| {
                        model_click.update(cx, |m, cx| {
                            m.switch_root(Route::Playlist { id: pl_id, tab: 0 }, cx)
                        });
                    })
                    .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                        if is_mine && special_type != 5 {
                            model_rclick.update(cx, |m, cx| {
                                m.open_rename_playlist_dialog(pl_id, pl_name_r.clone(), cx);
                            });
                        } else if !is_mine {
                            model_rclick.update(cx, |m, cx| {
                                m.open_delete_playlist_dialog(pl_id, pl_name_r.clone(), true, cx);
                            });
                        }
                    })
                    .child(cover_box(
                        art,
                        pl.cover(),
                        80,
                        px(22.0),
                        px(5.0),
                        true,
                        palette,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .truncate()
                            .child(pl_name),
                    )
            }))
        })
}

fn render_account_row(
    model: &Entity<AppModel>,
    profile: Option<&lilt_core::Profile>,
    restore: &crate::state::AccountRestoreState,
    menu_open: bool,
    palette: Palette,
    sp: SidebarPalette,
    cx: &App,
) -> impl IntoElement {
    let model_toggle = model.clone();
    let model_profile = model.clone();
    let model_signout = model.clone();
    let model_login = model.clone();
    let model_retry = model.clone();
    let art = &model.read(cx).services.art;

    let label = if let Some(prof) = profile {
        prof.nickname.clone()
    } else if restore.loading {
        "正在恢复登录".to_string()
    } else if restore.failed {
        "登录恢复失败".to_string()
    } else {
        "未登录".to_string()
    };

    div()
        .relative()
        .w_full()
        .when(menu_open, |el| {
            el.child(
                div()
                    .id("account-popover")
                    .absolute()
                    .bottom(px(46.0))
                    .left_0()
                    .right_0()
                    .p(px(5.0))
                    .gap(px(2.0))
                    .rounded(px(12.0))
                    .bg(palette.popover.fill)
                    .border_1()
                    .border_color(palette.popover.edge)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .when_some(profile, |el, prof| {
                        let uid = prof.user_id;
                        el.child(account_menu_btn(
                            "acc-home",
                            ICON_USER,
                            "我的主页",
                            palette,
                            move |cx| {
                                model_profile.update(cx, |m, cx| {
                                    m.account_menu_open = false;
                                    m.open_route(Route::User { id: uid }, cx);
                                });
                            },
                        ))
                        .child(div().h(px(1.0)).mx(px(8.0)).my(px(2.0)).bg(palette.popover.edge))
                        .child(account_menu_btn(
                            "acc-signout",
                            ICON_SIGN_OUT,
                            "退出登录",
                            palette,
                            move |cx| {
                                model_signout.update(cx, |m, cx| {
                                    m.account_menu_open = false;
                                    m.sign_out_open = true;
                                    cx.notify();
                                });
                            },
                        ))
                    })
                    .when(profile.is_none(), |el| {
                        el.when(restore.failed, |el| {
                            el.child(account_menu_btn(
                                "acc-retry",
                                ICON_USER,
                                "重试恢复登录",
                                palette,
                                move |cx| {
                                    model_retry.update(cx, |m, cx| {
                                        m.account_menu_open = false;
                                        m.account.update(cx, |acc, cx| acc.start_restore_session(cx));
                                        cx.notify();
                                    });
                                },
                            ))
                        })
                        .child(account_menu_btn(
                            "acc-login",
                            ICON_USER,
                            "登录 QQ 音乐",
                            palette,
                            move |cx| {
                                model_login.update(cx, |m, cx| {
                                    m.account_menu_open = false;
                                    m.account.update(cx, |acc, cx| acc.open_login(false, cx));
                                    cx.notify();
                                });
                            },
                        ))
                    }),
            )
        })
        .child(
            div()
                .id("account-row")
                .h(px(40.0))
                .w_full()
                .px(px(8.0))
                .gap(px(10.0))
                .rounded(px(10.0))
                .flex()
                .items_center()
                .cursor_pointer()
                .bg(if menu_open {
                    sp.account_open_bg
                } else {
                    gpui::transparent_black()
                })
                .hover(move |s| s.bg(sp.hover_fill))
                .on_click(move |_, _, cx| {
                    model_toggle.update(cx, |m, cx| {
                        m.account_menu_open = !m.account_menu_open;
                        cx.notify();
                    });
                })
                .map(|el| {
                    if let Some(prof) = profile {
                        el.child(cover_box(
                            art,
                            &prof.avatar_url,
                            80,
                            px(26.0),
                            px(13.0),
                            true,
                            palette,
                        ))
                    } else {
                        el.child(
                            div()
                                .w(px(26.0))
                                .h(px(26.0))
                                .rounded_full()
                                .bg(palette.press)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(ICON_USER, px(14.0), palette.muted)),
                        )
                    }
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.0))
                        .font_weight(if profile.is_some() {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::MEDIUM
                        })
                        .text_color(if profile.is_some() {
                            palette.text
                        } else {
                            palette.muted
                        })
                        .truncate()
                        .child(label),
                )
                .child(icon(ICON_UP_DOWN, px(13.0), palette.faint)),
        )
}

fn account_menu_btn(
    id: &'static str,
    svg_bytes: &'static [u8],
    label: &'static str,
    palette: Palette,
    on_click: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .h(px(30.0))
        .px(px(8.0))
        .gap(px(9.0))
        .rounded(px(7.0))
        .flex()
        .items_center()
        .cursor_pointer()
        .text_color(palette.text)
        .hover(|s| s.bg(palette.press))
        .on_click(move |_, _, cx| on_click(cx))
        .child(icon(svg_bytes, px(15.0), palette.muted))
        .child(div().flex_1().text_size(px(13.0)).child(label))
}
