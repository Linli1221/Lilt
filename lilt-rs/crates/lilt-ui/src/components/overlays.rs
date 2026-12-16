//! Overlays: QR Login modal, Play Queue Drawer (`uniform_list`), Track Context Menu,
//! Playlist Name/Delete dialogs, Sign-Out confirm, Cache Migration Overlay, and Toast.

use std::sync::Arc;

use gpui::{
    AnyElement, App, ElementId, Entity, FontWeight, ImageSource, InteractiveElement, IntoElement,
    MouseButton, ObjectFit, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    StyledImage, div, img, prelude::FluentBuilder, px, uniform_list,
};
use lilt_core::QrLoginState;

use crate::components::cards::{pill_button, segmented_control};
use crate::components::cover::{cover_box, format_duration};
use crate::components::text_input::TextInput;
use crate::icons::{ICON_CHECK, ICON_REPEAT, ICON_TRASH, ICON_X, icon};
use crate::state::{AppModel, CacheMigrationPhase, Route};
use crate::theme::{Palette, radix_green, radix_ink, radix_paper, radix_sage};

pub fn render_overlays(
    model: &Entity<AppModel>,
    name_input: &Entity<TextInput>,
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let m = model.read(cx);
    let acc = m.account.read(cx);
    let player = m.player.read(cx);
    let settings = m.settings.read(cx);

    let qr_open = acc.qr.open;
    let queue_open = player.queue_drawer_open && !player.now_playing_open;
    let name_open = m.name_dialog.open;
    let delete_open = m.delete_dialog.open;
    let sign_out_open = m.sign_out_open;
    let ctx_menu = m.context_menu.clone();
    let migration = settings.migration.clone();
    let toast = m.toast.clone();

    div()
        .absolute()
        .inset_0()
        // Context menu backdrop & menu
        .when_some(ctx_menu, |el, menu| {
            el.child(render_context_menu(model, &menu, palette, cx))
        })
        // Play Queue Drawer (above bottom player bar)
        .when(queue_open, |el| {
            el.child(render_queue_drawer(model, palette, cx))
        })
        // QR Login Modal
        .when(qr_open, |el| {
            el.child(render_qr_login_modal(model, palette, cx))
        })
        // Playlist Name / Rename Dialog
        .when(name_open, |el| {
            el.child(render_name_dialog(model, name_input, palette, cx))
        })
        // Delete / Unfavorite Confirmation Dialog
        .when(delete_open, |el| {
            el.child(render_delete_dialog(model, palette, cx))
        })
        // Sign-Out Confirmation Dialog
        .when(sign_out_open, |el| {
            el.child(render_sign_out_dialog(model, palette))
        })
        // Cache Migration Overlay
        .when(migration.phase != CacheMigrationPhase::Idle, |el| {
            el.child(render_cache_migration_overlay(&migration, palette))
        })
        // Toast Banner
        .when_some(toast, |el, msg| {
            el.child(render_toast_banner(model, &msg, palette))
        })
        .into_any_element()
}

fn render_qr_login_modal(
    model: &Entity<AppModel>,
    palette: Palette,
    cx: &App,
) -> AnyElement {
    let acc = model.read(cx).account.read(cx);
    let qr = &acc.qr;
    let channel = if qr.is_wechat() { "微信" } else { "QQ" };

    let (title, sub) = if qr.finished {
        let nick = acc
            .profile
            .as_ref()
            .map(|p| p.nickname.as_str())
            .unwrap_or("");
        ("登录成功", format!("欢迎回来，{nick}"))
    } else if let Some(ref err) = qr.error {
        ("登录失败", err.clone())
    } else if qr.status == Some(QrLoginState::Scanned) {
        ("扫描成功", "请在手机上确认登录".to_string())
    } else if qr.status == Some(QrLoginState::Expired) {
        ("扫码登录", "二维码已失效".to_string())
    } else {
        ("扫码登录", format!("打开{channel}，扫一扫登录"))
    };

    let dim_qr = matches!(
        qr.status,
        Some(QrLoginState::Scanned) | Some(QrLoginState::Expired)
    ) || qr.finished
        || qr.error.is_some();

    let model_bg = model.clone();
    let model_seg = model.clone();
    let model_refresh = model.clone();
    let model_close = model.clone();
    let wechat = qr.is_wechat();

    div()
        .id("qr-login-backdrop")
        .absolute()
        .inset_0()
        .bg(radix_ink().opacity(0.4))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            model_bg.update(cx, |m, cx| {
                m.account.update(cx, |acc, cx| acc.close_login(cx));
                cx.notify();
            });
        })
        .child(
            div()
                .id("qr-login-panel")
                .w(px(340.0))
                .p(px(26.0))
                .rounded(px(22.0))
                .bg(palette.bg)
                .border_1()
                .border_color(palette.hairline)
                .shadow_xl()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().w(px(24.0)))
                        .child(
                            div()
                                .text_size(px(20.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text)
                                .child(title),
                        )
                        .child(
                            div()
                                .id("qr-close-btn")
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(palette.hover))
                                .on_click(move |_, _, cx| {
                                    model_close.update(cx, |m, cx| {
                                        m.account.update(cx, |acc, cx| acc.close_login(cx));
                                        cx.notify();
                                    });
                                })
                                .child(icon(ICON_X, px(14.0), palette.muted)),
                        ),
                )
                .when(!qr.finished, |el| {
                    el.child(segmented_control(
                        "login-kind",
                        &["QQ", "微信"],
                        if wechat { 1 } else { 0 },
                        palette,
                        move |idx, cx| {
                            model_seg.update(cx, |m, cx| {
                                m.account
                                    .update(cx, |acc, cx| acc.open_login(idx == 1, cx));
                                cx.notify();
                            });
                        },
                    ))
                })
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(palette.muted)
                        .text_center()
                        .mb(px(6.0))
                        .child(sub),
                )
                .child(
                    div()
                        .w(px(212.0))
                        .h(px(212.0))
                        .rounded(px(16.0))
                        .bg(radix_paper())
                        .border_1()
                        .border_color(palette.hairline)
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .when_some(qr.code_image.clone(), |el, code_img| {
                            el.child(
                                div()
                                    .size_full()
                                    .p(px(10.0))
                                    .when(dim_qr, |d| d.opacity(0.14))
                                    .child(
                                        img(ImageSource::Render(code_img))
                                            .size_full()
                                            .object_fit(ObjectFit::Contain),
                                    ),
                            )
                        })
                        .when(qr.code_image.is_none() && qr.error.is_none(), |el| {
                            el.child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(radix_sage(false, 11))
                                    .child("正在生成二维码…"),
                            )
                        })
                        .when(
                            qr.status == Some(QrLoginState::Expired) || qr.error.is_some(),
                            |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(pill_button(
                                            "qr-refresh",
                                            Some(ICON_REPEAT),
                                            "刷新二维码",
                                            palette.accent,
                                            palette.on_accent,
                                            move |cx| {
                                                model_refresh.update(cx, |m, cx| {
                                                    m.account.update(cx, |acc, cx| {
                                                        acc.open_login(wechat, cx)
                                                    });
                                                    cx.notify();
                                                });
                                            },
                                        )),
                                )
                            },
                        )
                        .when(
                            qr.status == Some(QrLoginState::Scanned) && !qr.scanner_name.is_empty(),
                            |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .text_size(px(14.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(radix_sage(false, 12))
                                                .child(qr.scanner_name.clone()),
                                        ),
                                )
                            },
                        ),
                ),
        )
        .into_any_element()
}

pub fn render_queue_drawer(
    model: &Entity<AppModel>,
    palette: Palette,
    cx: &App,
) -> AnyElement {
    let m = model.read(cx);
    let player = m.player.read(cx);
    let snap = &player.snapshot;
    let queue = Arc::new(snap.queue.clone());
    let current_id = snap.current.as_ref().map(|t| t.id);
    let count = queue.len();
    let scroll_handle = player.queue_scroll_handle.clone();
    let art = Arc::clone(&m.services.art);
    let model_close = model.clone();
    let model_list = model.clone();

    div()
        .id("queue-drawer-backdrop")
        .absolute()
        .inset_0()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            model_close.update(cx, |m, cx| {
                m.player.update(cx, |p, cx| {
                    p.queue_drawer_open = false;
                    cx.notify();
                });
            });
        })
        .child(
            div()
                .id("queue-drawer-panel")
                .absolute()
                .right(px(20.0))
                .bottom(px(94.0))
                .w(px(340.0))
                .h(px(440.0))
                .max_h(px(480.0))
                .rounded(px(14.0))
                .bg(palette.popover.fill)
                .border_1()
                .border_color(palette.popover.edge)
                .shadow_xl()
                .flex()
                .flex_col()
                .py(px(8.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .h(px(40.0))
                        .px(px(18.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text)
                                .child("播放列表"),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.muted)
                                .child(format!("{count}")),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .px(px(8.0))
                        .child(
                            uniform_list("queue-drawer-list", count, move |range, _w, _cx| {
                                let mut out = Vec::with_capacity(range.len());
                                for idx in range {
                                    let tr = &queue[idx];
                                    let is_cur = current_id == Some(tr.id);
                                    let model_play = model_list.clone();
                                    let model_rm = model_list.clone();
                                    let queue_all = queue.as_ref().clone();

                                    out.push(
                                        div()
                                            .id(ElementId::Name(SharedString::from(format!(
                                                "q-item-{}-{}",
                                                idx, tr.id
                                            ))))
                                            .h(px(54.0))
                                            .px(px(10.0))
                                            .gap(px(10.0))
                                            .rounded(px(8.0))
                                            .flex()
                                            .items_center()
                                            .cursor_pointer()
                                            .when(is_cur, |el| el.bg(palette.accent.opacity(0.12)))
                                            .hover(|s| s.bg(palette.hover))
                                            .on_click(move |_, _, cx| {
                                                model_play.update(cx, |m, cx| {
                                                    if is_cur {
                                                        m.player
                                                            .update(cx, |p, cx| p.toggle_play(cx));
                                                    } else {
                                                        m.play_tracks(queue_all.clone(), idx, cx);
                                                    }
                                                });
                                            })
                                            .child(cover_box(
                                                &art,
                                                &tr.album.pic_url,
                                                96,
                                                px(36.0),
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
                                                    .gap(px(2.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(if is_cur {
                                                                radix_green(palette.dark, 11)
                                                            } else {
                                                                palette.text
                                                            })
                                                            .truncate()
                                                            .child(tr.name.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.5))
                                                            .text_color(palette.muted)
                                                            .truncate()
                                                            .child(tr.artist_names()),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(palette.faint)
                                                    .child(format_duration(tr.length())),
                                            )
                                            .child(
                                                div()
                                                    .id(ElementId::Name(SharedString::from(
                                                        format!("q-rm-{idx}"),
                                                    )))
                                                    .w(px(24.0))
                                                    .h(px(24.0))
                                                    .rounded_full()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(palette.press))
                                                    .on_click(move |_, _, cx| {
                                                        cx.stop_propagation();
                                                        model_rm.update(cx, |m, cx| {
                                                            m.player.update(cx, |p, cx| {
                                                                p.remove_from_queue(idx, cx)
                                                            });
                                                        });
                                                    })
                                                    .child(icon(ICON_TRASH, px(12.0), palette.muted)),
                                            )
                                            .into_any_element(),
                                    );
                                }
                                out
                            })
                            .track_scroll(&scroll_handle)
                            .size_full(),
                        ),
                ),
        )
        .into_any_element()
}

fn render_context_menu(
    model: &Entity<AppModel>,
    menu: &crate::state::ContextMenuState,
    palette: Palette,
    cx: &App,
) -> AnyElement {
    let m = model.read(cx);
    let acc = m.account.read(cx);
    let signed_in = acc.profile.is_some();
    let editable_targets: Vec<(i64, String)> = acc
        .mine
        .iter()
        .filter(|p| p.special_type != 5 && p.id != menu.playlist_id)
        .map(|p| (p.id, p.name.clone()))
        .collect();
    let can_remove_from_pl = acc.editable_playlist(menu.playlist_id).is_some();
    let playable = menu.track.playable();
    let artists: Vec<(i64, String)> = menu
        .track
        .artists
        .iter()
        .filter(|a| a.id != 0)
        .map(|a| (a.id, a.name.clone()))
        .collect();
    let album_id = menu.track.album.id;

    let model_bg = model.clone();
    let tr_next = menu.track.clone();
    let tr_name = menu.track.name.clone();
    let tr_name_ar = format!("{} - {}", menu.track.name, menu.track.artist_names());
    let tr_url = menu.track.detail_url();
    let tr_new_pl = menu.track.clone();
    let tr_id = menu.track.id;
    let pid = menu.playlist_id;
    let queue_idx = menu.queue_index;

    let model_next = model.clone();
    let model_copy1 = model.clone();
    let model_copy2 = model.clone();
    let model_copy3 = model.clone();
    let model_album = model.clone();
    let model_new_pl = model.clone();
    let model_rm_pl = model.clone();
    let model_rm_q = model.clone();
    let model_sub_pl = model.clone();
    let model_sub_ar = model.clone();

    let left = menu.position_x.min(920.0).max(8.0);
    let top = menu.position_y.min(480.0).max(8.0);

    div()
        .id("ctx-menu-backdrop")
        .absolute()
        .inset_0()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            model_bg.update(cx, |m, cx| {
                m.context_menu = None;
                cx.notify();
            });
        })
        .child(
            div()
                .id("ctx-menu-panel")
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(210.0))
                .p(px(5.0))
                .gap(px(2.0))
                .rounded(px(12.0))
                .bg(palette.popover.fill)
                .border_1()
                .border_color(palette.popover.edge)
                .shadow_xl()
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(ctx_item(
                    "ctx-next",
                    "下一首播放",
                    playable,
                    palette,
                    move |cx| {
                        model_next.update(cx, |m, cx| {
                            m.context_menu = None;
                            m.player
                                .update(cx, |p, cx| p.enqueue_next(tr_next.clone(), cx));
                            m.push_toast("已设为下一首播放");
                            cx.notify();
                        });
                    },
                ))
                .child(div().h(px(1.0)).mx(px(6.0)).my(px(2.0)).bg(palette.popover.edge))
                .child(ctx_item("ctx-c1", "复制歌名", true, palette, move |cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(tr_name.clone()));
                    model_copy1.update(cx, |m, cx| {
                        m.context_menu = None;
                        m.push_toast("已复制歌名");
                        cx.notify();
                    });
                }))
                .child(ctx_item(
                    "ctx-c2",
                    "复制歌名和歌手",
                    true,
                    palette,
                    move |cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(tr_name_ar.clone()));
                        model_copy2.update(cx, |m, cx| {
                            m.context_menu = None;
                            m.push_toast("已复制歌名和歌手");
                            cx.notify();
                        });
                    },
                ))
                .child(ctx_item("ctx-c3", "复制链接", true, palette, move |cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(tr_url.clone()));
                    model_copy3.update(cx, |m, cx| {
                        m.context_menu = None;
                        m.push_toast("已复制链接");
                        cx.notify();
                    });
                }))
                .when(!artists.is_empty() || album_id > 0, |el| {
                    el.child(div().h(px(1.0)).mx(px(6.0)).my(px(2.0)).bg(palette.popover.edge))
                })
                .when(artists.len() == 1, |el| {
                    let aid = artists[0].0;
                    let model_ar = model.clone();
                    el.child(ctx_item("ctx-ar", "查看歌手", true, palette, move |cx| {
                        model_ar.update(cx, |m, cx| {
                            m.context_menu = None;
                            m.open_route(
                                Route::Artist {
                                    id: aid,
                                    tab: Default::default(),
                                },
                                cx,
                            );
                        });
                    }))
                })
                .when(artists.len() > 1, |el| {
                    el.child(ctx_item(
                        "ctx-ars",
                        if menu.submenu_artists {
                            "查看歌手 ▾"
                        } else {
                            "查看歌手 ▸"
                        },
                        true,
                        palette,
                        move |cx| {
                            model_sub_ar.update(cx, |m, cx| {
                                if let Some(ref mut cm) = m.context_menu {
                                    cm.submenu_artists = !cm.submenu_artists;
                                }
                                cx.notify();
                            });
                        },
                    ))
                    .when(menu.submenu_artists, |el| {
                        el.children(artists.iter().map(|(aid, aname)| {
                            let aid = *aid;
                            let model_ar = model.clone();
                            ctx_item(
                                SharedString::from(format!("ctx-ar-{aid}")),
                                &format!("  {aname}"),
                                true,
                                palette,
                                move |cx| {
                                    model_ar.update(cx, |m, cx| {
                                        m.context_menu = None;
                                        m.open_route(
                                            Route::Artist {
                                                id: aid,
                                                tab: Default::default(),
                                            },
                                            cx,
                                        );
                                    });
                                },
                            )
                        }))
                    })
                })
                .when(album_id > 0, |el| {
                    el.child(ctx_item("ctx-al", "查看专辑", true, palette, move |cx| {
                        model_album.update(cx, |m, cx| {
                            m.context_menu = None;
                            m.open_route(Route::Album { id: album_id }, cx);
                        });
                    }))
                })
                .when(signed_in, |el| {
                    el.child(div().h(px(1.0)).mx(px(6.0)).my(px(2.0)).bg(palette.popover.edge))
                        .child(ctx_item(
                            "ctx-add-pl",
                            if menu.submenu_add_to_playlist {
                                "添加到歌单 ▾"
                            } else {
                                "添加到歌单 ▸"
                            },
                            true,
                            palette,
                            move |cx| {
                                model_sub_pl.update(cx, |m, cx| {
                                    if let Some(ref mut cm) = m.context_menu {
                                        cm.submenu_add_to_playlist = !cm.submenu_add_to_playlist;
                                    }
                                    cx.notify();
                                });
                            },
                        ))
                        .when(menu.submenu_add_to_playlist, |el| {
                            el.child(ctx_item(
                                "ctx-new-pl",
                                "  新建歌单…",
                                true,
                                palette,
                                move |cx| {
                                    model_new_pl.update(cx, |m, cx| {
                                        m.context_menu = None;
                                        m.open_new_playlist_dialog(Some(tr_new_pl.clone()), cx);
                                    });
                                },
                            ))
                            .children(editable_targets.iter().map(|(target_pid, pname)| {
                                let tpid = *target_pid;
                                let model_add = model.clone();
                                ctx_item(
                                    SharedString::from(format!("ctx-add-{tpid}")),
                                    &format!("  {pname}"),
                                    true,
                                    palette,
                                    move |cx| {
                                        model_add.update(cx, |m, cx| {
                                            m.context_menu = None;
                                            m.library.update(cx, |lib, cx| {
                                                lib.add_track_to_playlist(tpid, tr_id, cx)
                                            });
                                            cx.notify();
                                        });
                                    },
                                )
                            }))
                        })
                        .when(can_remove_from_pl, |el| {
                            el.child(ctx_item(
                                "ctx-rm-pl",
                                "从歌单中移除",
                                true,
                                palette,
                                move |cx| {
                                    model_rm_pl.update(cx, |m, cx| {
                                        m.context_menu = None;
                                        m.library.update(cx, |lib, cx| {
                                            lib.remove_track_from_playlist(pid, tr_id, cx)
                                        });
                                        cx.notify();
                                    });
                                },
                            ))
                        })
                })
                .when_some(queue_idx, |el, qix| {
                    el.child(div().h(px(1.0)).mx(px(6.0)).my(px(2.0)).bg(palette.popover.edge))
                        .child(ctx_item(
                            "ctx-rm-q",
                            "移除歌曲",
                            true,
                            palette,
                            move |cx| {
                                model_rm_q.update(cx, |m, cx| {
                                    m.context_menu = None;
                                    m.player
                                        .update(cx, |p, cx| p.remove_from_queue(qix, cx));
                                    cx.notify();
                                });
                            },
                        ))
                }),
        )
        .into_any_element()
}

fn ctx_item(
    id: impl Into<ElementId>,
    label: &str,
    enabled: bool,
    palette: Palette,
    on_click: impl Fn(&mut App) + 'static,
) -> AnyElement {
    div()
        .id(id.into())
        .h(px(30.0))
        .px(px(10.0))
        .rounded(px(7.0))
        .flex()
        .items_center()
        .text_size(px(13.0))
        .text_color(if enabled { palette.text } else { palette.faint })
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(palette.press))
                .on_click(move |_, _, cx| on_click(cx))
        })
        .child(label.to_string())
        .into_any_element()
}

fn render_name_dialog(
    model: &Entity<AppModel>,
    name_input: &Entity<TextInput>,
    palette: Palette,
    cx: &App,
) -> AnyElement {
    let dlg = &model.read(cx).name_dialog;
    let is_rename = dlg.rename_playlist_id.is_some();
    let title = if is_rename { "重命名歌单" } else { "新建歌单" };
    let action_label = if dlg.busy {
        "正在创建…"
    } else if is_rename {
        "保存"
    } else {
        "创建"
    };
    let can_submit = !dlg.busy && !dlg.draft.trim().is_empty();

    let model_bg = model.clone();
    let model_cancel = model.clone();
    let model_ok = model.clone();
    let input_view = name_input.clone();

    div()
        .id("name-dialog-backdrop")
        .absolute()
        .inset_0()
        .bg(radix_ink().opacity(0.35))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            model_bg.update(cx, |m, cx| {
                m.name_dialog.open = false;
                cx.notify();
            });
        })
        .child(
            div()
                .id("name-dialog-panel")
                .w(px(360.0))
                .p(px(22.0))
                .rounded(px(18.0))
                .bg(palette.bg)
                .border_1()
                .border_color(palette.hairline)
                .shadow_xl()
                .flex()
                .flex_col()
                .gap(px(14.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .text_size(px(17.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text)
                        .child(title),
                )
                .child(
                    div()
                        .h(px(36.0))
                        .px(px(12.0))
                        .rounded(px(8.0))
                        .bg(palette.hover)
                        .border_1()
                        .border_color(palette.hairline)
                        .child(input_view),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(10.0))
                        .child(pill_button(
                            "name-cancel",
                            None,
                            "取消",
                            palette.hover,
                            palette.text,
                            move |cx| {
                                model_cancel.update(cx, |m, cx| {
                                    m.name_dialog.open = false;
                                    cx.notify();
                                });
                            },
                        ))
                        .child(pill_button(
                            "name-submit",
                            None,
                            action_label,
                            if can_submit {
                                palette.accent
                            } else {
                                palette.press
                            },
                            if can_submit {
                                palette.on_accent
                            } else {
                                palette.muted
                            },
                            move |cx| {
                                if can_submit {
                                    model_ok.update(cx, |m, cx| m.submit_name_dialog(cx));
                                }
                            },
                        )),
                ),
        )
        .into_any_element()
}

fn render_delete_dialog(
    model: &Entity<AppModel>,
    palette: Palette,
    cx: &App,
) -> AnyElement {
    let dlg = &model.read(cx).delete_dialog;
    let title = if dlg.is_unfavorite {
        "取消收藏歌单"
    } else {
        "删除歌单"
    };
    let action_label = if dlg.is_unfavorite {
        "取消收藏"
    } else {
        "删除"
    };
    let message = if dlg.is_unfavorite {
        format!("确定取消收藏歌单“{}”吗？", dlg.playlist_name)
    } else {
        format!("确定删除歌单“{}”吗？删除后无法恢复。", dlg.playlist_name)
    };

    let model_bg = model.clone();
    let model_cancel = model.clone();
    let model_ok = model.clone();

    div()
        .id("delete-dialog-backdrop")
        .absolute()
        .inset_0()
        .bg(radix_ink().opacity(0.35))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            model_bg.update(cx, |m, cx| {
                m.delete_dialog.open = false;
                cx.notify();
            });
        })
        .child(
            div()
                .w(px(340.0))
                .p(px(22.0))
                .rounded(px(18.0))
                .bg(palette.bg)
                .border_1()
                .border_color(palette.hairline)
                .shadow_xl()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .text_size(px(17.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(palette.muted)
                        .child(message),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(10.0))
                        .mt(px(8.0))
                        .child(pill_button(
                            "del-cancel",
                            None,
                            "取消",
                            palette.hover,
                            palette.text,
                            move |cx| {
                                model_cancel.update(cx, |m, cx| {
                                    m.delete_dialog.open = false;
                                    cx.notify();
                                });
                            },
                        ))
                        .child(pill_button(
                            "del-confirm",
                            None,
                            action_label,
                            palette.danger_bg,
                            palette.danger,
                            move |cx| {
                                model_ok.update(cx, |m, cx| m.confirm_delete_playlist(cx));
                            },
                        )),
                ),
        )
        .into_any_element()
}

fn render_sign_out_dialog(model: &Entity<AppModel>, palette: Palette) -> AnyElement {
    let model_bg = model.clone();
    let model_cancel = model.clone();
    let model_ok = model.clone();

    div()
        .id("signout-dialog-backdrop")
        .absolute()
        .inset_0()
        .bg(radix_ink().opacity(0.35))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            model_bg.update(cx, |m, cx| {
                m.sign_out_open = false;
                cx.notify();
            });
        })
        .child(
            div()
                .w(px(300.0))
                .p(px(22.0))
                .rounded(px(20.0))
                .bg(palette.bg)
                .border_1()
                .border_color(palette.hairline)
                .shadow_xl()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(16.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .text_size(px(18.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text)
                        .child("退出当前账号？"),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .gap(px(12.0))
                        .child(pill_button(
                            "signout-cancel",
                            None,
                            "取消",
                            palette.hover,
                            palette.text,
                            move |cx| {
                                model_cancel.update(cx, |m, cx| {
                                    m.sign_out_open = false;
                                    cx.notify();
                                });
                            },
                        ))
                        .child(pill_button(
                            "signout-confirm",
                            None,
                            "确认退出",
                            palette.danger_bg,
                            palette.danger,
                            move |cx| {
                                model_ok.update(cx, |m, cx| {
                                    m.sign_out_open = false;
                                    m.account.update(cx, |acc, cx| acc.sign_out(cx));
                                    cx.notify();
                                });
                            },
                        )),
                ),
        )
        .into_any_element()
}

fn render_cache_migration_overlay(
    migration: &crate::state::CacheMigrationState,
    palette: Palette,
) -> AnyElement {
    let title = match migration.phase {
        CacheMigrationPhase::Preparing => "正在准备迁移缓存",
        CacheMigrationPhase::Copying => "正在迁移缓存",
        CacheMigrationPhase::Done => "缓存目录已生效",
        CacheMigrationPhase::Idle => "",
    };
    let ratio = if migration.total_bytes > 0 {
        (migration.done_bytes as f32 / migration.total_bytes as f32).clamp(0.0, 1.0)
    } else if migration.phase == CacheMigrationPhase::Done {
        1.0
    } else {
        0.0
    };
    let detail = match migration.phase {
        CacheMigrationPhase::Preparing => migration.target_dir.clone(),
        CacheMigrationPhase::Done => {
            if migration.total_bytes > 0 {
                format!("已迁移 {}，无需重启", format_mb(migration.total_bytes))
            } else {
                "已切换至新目录，无需重启".to_string()
            }
        }
        CacheMigrationPhase::Copying => {
            if migration.total_bytes == 0 {
                "正在扫描缓存文件…".to_string()
            } else {
                format!(
                    "{}% · {} / {}",
                    (ratio * 100.0) as u32,
                    format_mb(migration.done_bytes),
                    format_mb(migration.total_bytes)
                )
            }
        }
        CacheMigrationPhase::Idle => String::new(),
    };

    div()
        .id("cache-migration-overlay")
        .absolute()
        .inset_0()
        .bg(radix_ink().opacity(if palette.dark { 0.42 } else { 0.18 }))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .w(px(320.0))
                .p(px(16.0))
                .rounded(px(16.0))
                .bg(palette.bg)
                .border_1()
                .border_color(palette.hairline)
                .shadow_xl()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .when(migration.phase == CacheMigrationPhase::Done, |el| {
                            el.child(icon(ICON_CHECK, px(16.0), palette.accent))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.text)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(palette.muted)
                                        .truncate()
                                        .child(detail),
                                ),
                        ),
                )
                .child(
                    div()
                        .h(px(3.0))
                        .w_full()
                        .rounded_full()
                        .bg(palette.press)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(ratio))
                                .bg(radix_green(palette.dark, 9)),
                        ),
                ),
        )
        .into_any_element()
}

fn render_toast_banner(
    model: &Entity<AppModel>,
    msg: &str,
    palette: Palette,
) -> AnyElement {
    let model_dismiss = model.clone();
    div()
        .absolute()
        .bottom(px(98.0))
        .left(px(232.0))
        .right_0()
        .flex()
        .justify_center()
        .child(
            div()
                .id("toast-banner")
                .px(px(16.0))
                .py(px(9.0))
                .rounded_full()
                .bg(palette.popover.fill)
                .border_1()
                .border_color(palette.popover.edge)
                .shadow_lg()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text)
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    model_dismiss.update(cx, |m, cx| {
                        m.clear_toast();
                        cx.notify();
                    });
                })
                .child(msg.to_string()),
        )
        .into_any_element()
}

pub fn format_mb(bytes: u64) -> String {
    if bytes >= (1 << 30) {
        format!("{:.2} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{} MB", bytes >> 20)
    }
}
