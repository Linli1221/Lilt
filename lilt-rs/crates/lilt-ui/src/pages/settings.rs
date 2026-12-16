//! Settings Page (`设置`) — General, Playback & Quality, Lyrics, Cache & Directory Migration,
//! Experimental Backdrops, and About & Updates.

use std::path::PathBuf;

use gpui::{
    AnyElement, App, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use lilt_core::{
    AppearanceMode, BackdropStyle, LyricsMode, ProgressEffect, UpdateState, VolumeBalanceMode,
};

use crate::components::cards::{page_heading, segmented_control};
use crate::state::{AppModel, Route};
use crate::theme::{Palette, radix_sage};

const QUALITY_LEVELS: &[(&str, &str)] = &[
    ("standard", "标准（128k）"),
    ("exhigh", "极高（320k）"),
    ("lossless", "无损（FLAC）"),
    ("hires", "Hi-Res（FLAC）"),
];

const CACHE_LIMITS: &[(i64, &str)] = &[
    (0, "关闭"),
    (1024, "1 GB"),
    (2048, "2 GB"),
    (5120, "5 GB"),
    (10240, "10 GB"),
];

pub fn render_settings_page(
    model: &Entity<AppModel>,
    palette: Palette,
    _window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let m = model.read(cx);
    let se = m.settings.read(cx);
    let s = se.settings.clone();
    let cache_dir_display = se
        .paths
        .song_cache_dir(&s)
        .to_string_lossy()
        .to_string();
    let cache_used = se.cache_used_bytes;
    let cache_err = se.cache_dir_error.clone();
    let cache_moving = se.migration.moving;
    let update_state = se.update_state;
    let update_release = se.update_release.clone();
    let scroll = model.update(cx, |m, _| m.page_scroll_handle(&Route::Settings));

    let app_idx = match s.effective_appearance() {
        AppearanceMode::System => 0,
        AppearanceMode::Light => 1,
        AppearanceMode::Dark => 2,
    };
    let mat_idx = match s.sidebar_material.as_str() {
        "mica" => 1,
        "solid" => 2,
        _ => 0,
    };
    let qual_idx = QUALITY_LEVELS
        .iter()
        .position(|(k, _)| *k == s.quality)
        .unwrap_or(1);
    let vb_idx = match s.effective_volume_balance() {
        VolumeBalanceMode::Off => 0,
        VolumeBalanceMode::Quiet => 1,
        VolumeBalanceMode::Standard => 2,
        VolumeBalanceMode::High => 3,
    };
    let prog_idx = match s.effective_progress_effect() {
        ProgressEffect::Standard => 0,
        ProgressEffect::Smoke => 1,
        ProgressEffect::Squiggly => 2,
    };
    let lyrics_mode_idx = match s.effective_lyrics_mode() {
        LyricsMode::Desktop => 0,
        LyricsMode::Taskbar => 1,
    };
    let bd_idx = match s.effective_backdrop_style() {
        BackdropStyle::Frosted => 0,
        BackdropStyle::Flow => 1,
        BackdropStyle::Fog => 2,
    };

    let model_app = model.clone();
    let model_mat = model.clone();
    let model_quit = model.clone();
    let model_qual = model.clone();
    let model_vb = model.clone();
    let model_fade = model.clone();
    let model_prog = model.clone();
    let model_lmode = model.clone();
    let model_dline = model.clone();
    let model_tbmat = model.clone();
    let model_tbcover = model.clone();
    let model_climit = model.clone();
    let model_cdir = model.clone();
    let model_cdef = model.clone();
    let model_cclear = model.clone();
    let model_bd = model.clone();
    let model_upd = model.clone();
    let model_autoupd = model.clone();

    let cache_usage_str = match cache_used {
        None => "正在计算已用空间…".to_string(),
        Some(n) if n >= (1 << 30) => format!("已用 {:.1} GB", n as f64 / (1u64 << 30) as f64),
        Some(n) => format!("已用 {} MB", n >> 20),
    };

    div()
        .id("settings-page")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .bg(palette.sidebar)
        .px(px(40.0))
        .pt(px(12.0))
        .pb(px(48.0))
        .flex()
        .justify_center()
        .child(
            div()
                .w_full()
                .max_w(px(760.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(page_heading("设置", "", palette))
                // 通用
                .child(setting_group(
                    "通用",
                    palette,
                    vec![
                        setting_row(
                            "外观",
                            "",
                            palette,
                            segmented_control(
                                "set-appearance",
                                &["跟随系统", "浅色", "深色"],
                                app_idx,
                                palette,
                                move |i, cx| {
                                    let mode = match i {
                                        1 => AppearanceMode::Light,
                                        2 => AppearanceMode::Dark,
                                        _ => AppearanceMode::System,
                                    };
                                    model_app.update(cx, |m, cx| {
                                        m.settings.update(cx, |s, cx| s.set_appearance(mode, cx));
                                    });
                                },
                            )
                            .into_any_element(),
                        ),
                        setting_row(
                            "侧边栏材质",
                            "",
                            palette,
                            segmented_control(
                                "set-sidebar-mat",
                                &["亚克力", "Mica", "纯色"],
                                mat_idx,
                                palette,
                                move |i, cx| {
                                    let mat = ["acrylic", "mica", "solid"][i];
                                    model_mat.update(cx, |m, cx| {
                                        m.settings
                                            .update(cx, |s, cx| s.set_sidebar_material(mat, cx));
                                    });
                                },
                            )
                            .into_any_element(),
                        ),
                        setting_row(
                            "关闭主窗口时最小化到托盘",
                            "",
                            palette,
                            setting_switch("set-hide-on-close", !s.quit_on_close, palette, move |cx| {
                                model_quit.update(cx, |m, cx| {
                                    m.settings.update(cx, |s, cx| {
                                        s.set_quit_on_close(!s.settings.quit_on_close, cx)
                                    });
                                });
                            }),
                        ),
                    ],
                ))
                // 播放与音质
                .child(setting_group(
                    "播放与音质",
                    palette,
                    vec![
                        setting_row(
                            "音质",
                            "下一首生效",
                            palette,
                            segmented_control(
                                "set-quality",
                                &["标准", "极高", "无损", "Hi-Res"],
                                qual_idx,
                                palette,
                                move |i, cx| {
                                    let q = QUALITY_LEVELS[i].0;
                                    model_qual.update(cx, |m, cx| {
                                        m.settings.update(cx, |s, cx| s.set_quality(q, cx));
                                    });
                                },
                            )
                            .into_any_element(),
                        ),
                        setting_row(
                            "音量平衡",
                            "",
                            palette,
                            segmented_control(
                                "set-vb",
                                &["关闭", "安静", "标准", "高音量"],
                                vb_idx,
                                palette,
                                move |i, cx| {
                                    let mode = match i {
                                        1 => VolumeBalanceMode::Quiet,
                                        2 => VolumeBalanceMode::Standard,
                                        3 => VolumeBalanceMode::High,
                                        _ => VolumeBalanceMode::Off,
                                    };
                                    model_vb.update(cx, |m, cx| {
                                        m.settings
                                            .update(cx, |s, cx| s.set_volume_balance(mode, cx));
                                    });
                                },
                            )
                            .into_any_element(),
                        ),
                        setting_row(
                            "播放操作淡入淡出",
                            "",
                            palette,
                            setting_switch("set-fade", s.playback_fade, palette, move |cx| {
                                model_fade.update(cx, |m, cx| {
                                    m.settings.update(cx, |s, cx| {
                                        s.set_playback_fade(!s.settings.playback_fade, cx)
                                    });
                                });
                            }),
                        ),
                        setting_row(
                            "进度条特效",
                            "",
                            palette,
                            segmented_control(
                                "set-progress-effect",
                                &["标准", "烟雾", "波浪"],
                                prog_idx,
                                palette,
                                move |i, cx| {
                                    let eff = match i {
                                        1 => ProgressEffect::Smoke,
                                        2 => ProgressEffect::Squiggly,
                                        _ => ProgressEffect::Standard,
                                    };
                                    model_prog.update(cx, |m, cx| {
                                        m.settings
                                            .update(cx, |s, cx| s.set_progress_effect(eff, cx));
                                    });
                                },
                            )
                            .into_any_element(),
                        ),
                    ],
                ))
                // 歌词
                .child(setting_group(
                    "歌词",
                    palette,
                    vec![
                        setting_row(
                            "外部歌词",
                            "",
                            palette,
                            segmented_control(
                                "set-lyrics-mode",
                                &["桌面歌词", "任务栏歌词"],
                                lyrics_mode_idx,
                                palette,
                                move |i, cx| {
                                    let mode = if i == 1 {
                                        LyricsMode::Taskbar
                                    } else {
                                        LyricsMode::Desktop
                                    };
                                    model_lmode.update(cx, |m, cx| {
                                        m.settings
                                            .update(cx, |s, cx| s.set_lyrics_mode(mode, cx));
                                    });
                                },
                            )
                            .into_any_element(),
                        ),
                        if lyrics_mode_idx == 0 {
                            setting_row(
                                "桌面歌词行数",
                                "双行仅针对中文歌",
                                palette,
                                segmented_control(
                                    "set-dline",
                                    &["单行", "双行"],
                                    usize::from(s.desktop_lyrics_double_line),
                                    palette,
                                    move |i, cx| {
                                        model_dline.update(cx, |m, cx| {
                                            m.settings.update(cx, |s, cx| {
                                                s.set_desktop_lyrics_double_line(i == 1, cx)
                                            });
                                        });
                                    },
                                )
                                .into_any_element(),
                            )
                        } else {
                            setting_row(
                                "任务栏面板材质",
                                "",
                                palette,
                                segmented_control(
                                    "set-tb-mat",
                                    &["亚克力", "白色"],
                                    usize::from(s.taskbar_lyrics_material == "white"),
                                    palette,
                                    move |i, cx| {
                                        let mat = if i == 1 { "white" } else { "acrylic" };
                                        model_tbmat.update(cx, |m, cx| {
                                            m.settings.update(cx, |s, cx| {
                                                s.set_taskbar_lyrics_material(mat.into(), cx)
                                            });
                                        });
                                    },
                                )
                                .into_any_element(),
                            )
                        },
                        setting_row(
                            "任务栏歌词封面",
                            "点击封面可展开播放控制",
                            palette,
                            setting_switch(
                                "set-tb-cover",
                                !s.taskbar_lyrics_hide_cover,
                                palette,
                                move |cx| {
                                    model_tbcover.update(cx, |m, cx| {
                                        m.settings.update(cx, |s, cx| {
                                            s.set_taskbar_lyrics_hide_cover(
                                                !s.settings.taskbar_lyrics_hide_cover,
                                                cx,
                                            )
                                        });
                                    });
                                },
                            ),
                        ),
                    ],
                ))
                // 缓存
                .child(setting_group(
                    "缓存",
                    palette,
                    vec![
                        setting_row(
                            "缓存上限",
                            &cache_usage_str,
                            palette,
                            segmented_control(
                                "set-cache-limit",
                                &["关闭", "1G", "2G", "5G", "10G"],
                                CACHE_LIMITS
                                    .iter()
                                    .position(|(mb, _)| *mb == s.cache_mb)
                                    .unwrap_or(2),
                                palette,
                                move |i, cx| {
                                    let mb = CACHE_LIMITS[i].0;
                                    model_climit.update(cx, |m, cx| {
                                        m.settings
                                            .update(cx, |s, cx| s.set_cache_limit_mb(mb, cx));
                                    });
                                },
                            )
                            .into_any_element(),
                        ),
                        setting_row(
                            "缓存目录",
                            cache_err.as_deref().unwrap_or(&cache_dir_display),
                            palette,
                            div()
                                .flex()
                                .gap(px(8.0))
                                .when(!s.cache_dir.is_empty(), |el| {
                                    el.child(setting_action_btn(
                                        "set-cache-default",
                                        "恢复默认",
                                        false,
                                        !cache_moving,
                                        palette,
                                        move |cx| {
                                            model_cdef.update(cx, |m, cx| {
                                                m.settings.update(cx, |s, cx| {
                                                    s.begin_cache_migration(String::new(), cx)
                                                });
                                            });
                                        },
                                    ))
                                })
                                .child(setting_action_btn(
                                    "set-cache-pick",
                                    "更改",
                                    false,
                                    !cache_moving,
                                    palette,
                                    move |cx| {
                                        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
                                            files: false,
                                            directories: true,
                                            multiple: false,
                                            prompt: Some("选择缓存目录".into()),
                                        });
                                        let model_c = model_cdir.clone();
                                        cx.spawn(async move |cx| {
                                            if let Ok(Ok(Some(paths))) = rx.await {
                                                if let Some(dir) = paths.into_iter().next() {
                                                    let dir_str: String =
                                                        PathBuf::from(dir)
                                                            .to_string_lossy()
                                                            .to_string();
                                                    let _ = model_c.update(cx, |m, cx| {
                                                        m.settings.update(cx, |s, cx| {
                                                            s.begin_cache_migration(dir_str, cx)
                                                        });
                                                    });
                                                }
                                            }
                                        })
                                        .detach();
                                    },
                                ))
                                .into_any_element(),
                        ),
                        setting_row(
                            "清除缓存",
                            "",
                            palette,
                            setting_action_btn(
                                "set-cache-clear",
                                "清除",
                                true,
                                !cache_moving && cache_used.unwrap_or(0) > 0,
                                palette,
                                move |cx| {
                                    model_cclear.update(cx, |m, cx| {
                                        m.settings.update(cx, |s, cx| s.clear_cache(cx));
                                    });
                                },
                            ),
                        ),
                    ],
                ))
                // 实验性功能
                .child(setting_group(
                    "实验性功能",
                    palette,
                    vec![setting_row(
                        "动态背景",
                        "播放时会增加耗电",
                        palette,
                        segmented_control(
                            "set-backdrop",
                            &["关闭", "流光", "烟雾"],
                            bd_idx,
                            palette,
                            move |i, cx| {
                                let bd = match i {
                                    1 => BackdropStyle::Flow,
                                    2 => BackdropStyle::Fog,
                                    _ => BackdropStyle::Frosted,
                                };
                                model_bd.update(cx, |m, cx| {
                                    m.settings.update(cx, |s, cx| s.set_backdrop_style(bd, cx));
                                });
                            },
                        )
                        .into_any_element(),
                    )],
                ))
                // 关于与更新
                .child(setting_group(
                    "关于与更新",
                    palette,
                    vec![
                        setting_row(
                            &format!("当前版本 {}", env!("CARGO_PKG_VERSION")),
                            match update_state {
                                UpdateState::Available => update_release
                                    .as_ref()
                                    .map(|r| format!("发现新版本 {}", r.version))
                                    .unwrap_or_default(),
                                UpdateState::Ready => "新版本已就绪".to_string(),
                                _ => String::new(),
                            }
                            .as_str(),
                            palette,
                            setting_action_btn(
                                "set-check-updates",
                                "检查更新",
                                false,
                                true,
                                palette,
                                move |cx| {
                                    model_upd.update(cx, |m, cx| {
                                        m.settings.update(cx, |s, cx| s.check_updates(cx));
                                    });
                                },
                            ),
                        ),
                        setting_row(
                            "自动检查更新",
                            "",
                            palette,
                            setting_switch(
                                "set-auto-updates",
                                s.auto_check_updates_enabled(),
                                palette,
                                move |cx| {
                                    model_autoupd.update(cx, |m, cx| {
                                        m.settings.update(cx, |s, cx| {
                                            let next = !s.settings.auto_check_updates_enabled();
                                            s.settings.auto_check_updates = Some(next);
                                            s.save();
                                            cx.notify();
                                        });
                                    });
                                },
                            ),
                        ),
                        setting_row(
                            "问题反馈",
                            "",
                            palette,
                            setting_action_btn(
                                "set-feedback",
                                "打开",
                                false,
                                true,
                                palette,
                                |cx| {
                                    cx.open_url("https://github.com/Amamiya23/Lilt/issues");
                                },
                            ),
                        ),
                    ],
                )),
        )
        .into_any_element()
}

fn setting_group(title: &str, palette: Palette, rows: Vec<AnyElement>) -> AnyElement {
    let mut card = div()
        .rounded(px(12.0))
        .bg(palette.bg)
        .border_1()
        .border_color(radix_sage(palette.dark, 5))
        .px(px(16.0))
        .flex()
        .flex_col();

    let count = rows.len();
    for (i, row) in rows.into_iter().enumerate() {
        card = card.child(row);
        if i + 1 < count {
            card = card.child(div().h(px(1.0)).w_full().bg(radix_sage(
                palette.dark,
                if palette.dark { 3 } else { 4 },
            )));
        }
    }

    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .mt(px(8.0))
        .child(
            div()
                .px(px(4.0))
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.muted)
                .child(title.to_string()),
        )
        .child(card)
        .into_any_element()
}

fn setting_row(
    label: &str,
    desc: &str,
    palette: Palette,
    control: AnyElement,
) -> AnyElement {
    div()
        .min_h(px(48.0))
        .py(px(10.0))
        .gap(px(16.0))
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text)
                        .child(label.to_string()),
                )
                .when(!desc.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.muted)
                            .truncate()
                            .child(desc.to_string()),
                    )
                }),
        )
        .child(control)
        .into_any_element()
}

fn setting_switch(
    id: &'static str,
    on: bool,
    palette: Palette,
    on_toggle: impl Fn(&mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .w(px(42.0))
        .h(px(24.0))
        .p(px(2.0))
        .rounded_full()
        .bg(if on { palette.accent } else { palette.press })
        .flex()
        .items_center()
        .when(on, |el| el.justify_end())
        .cursor_pointer()
        .on_click(move |_, _, cx| on_toggle(cx))
        .child(
            div()
                .w(px(20.0))
                .h(px(20.0))
                .rounded_full()
                .bg(palette.popover.knob)
                .shadow_sm(),
        )
        .into_any_element()
}

fn setting_action_btn(
    id: impl Into<ElementId>,
    label: &str,
    danger: bool,
    enabled: bool,
    palette: Palette,
    on_click: impl Fn(&mut App) + 'static,
) -> AnyElement {
    let fg = if !enabled {
        palette.faint
    } else if danger {
        palette.danger
    } else {
        palette.text
    };
    let bg = if palette.dark {
        radix_sage(true, 3)
    } else {
        palette.popover.knob
    };

    div()
        .id(id.into())
        .h(px(32.0))
        .min_w(px(76.0))
        .px(px(14.0))
        .rounded(px(8.0))
        .bg(bg)
        .border_1()
        .border_color(radix_sage(palette.dark, 6))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(13.0))
        .text_color(fg)
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(palette.hover))
                .on_click(move |_, _, cx| on_click(cx))
        })
        .child(SharedString::from(label.to_string()))
        .into_any_element()
}
