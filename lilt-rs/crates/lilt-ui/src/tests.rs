use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use gpui::{AppContext, Modifiers, TestAppContext};
use lilt_core::AppPaths;
use lilt_core::mocks::{MockAudioEngine, MockMusicApi};
use lilt_core::{
    Album, AlbumProfile, AppearanceMode, Artist, LyricLine, LyricsMode, Playlist, Profile,
    ProgressEffect, RepeatMode, SearchResult, SearchSource, Settings, Suggestions, Track,
    VolumeBalanceMode,
};

use crate::app_view::{LiltRootView, build_app_model, register_key_bindings};
use crate::artwork::{
    ArtPipeline, DecodedArt, decode_cover_to_render_image, first_webp_frame, sized_cover_url,
    still_cover,
};
use crate::music_font::{
    MusicLang, MusicSpan, music_language, music_spans, original_lyrics_language,
};
use crate::state::home::{SongShelfPager, daily_renewed};
use crate::state::search::{build_suggestion_list, match_mine_playlists};
use crate::state::{AppServices, ArtistTab, PageScrollCache, Route, SearchTab};
use crate::theme::{
    Palette, SidebarPalette, radix_amber, radix_black, radix_blue_9, radix_cyan_9, radix_gray,
    radix_green, radix_orange_9, radix_pink_9, radix_purple_9, radix_red, radix_sage,
    radix_white, resolve_dark_theme,
};

fn make_test_services(tmp: &tempfile::TempDir) -> AppServices {
    let api = Arc::new(MockMusicApi::default());
    let audio = Arc::new(MockAudioEngine::default());
    let paths = AppPaths::with_roots(
        tmp.path().join("user_data"),
        tmp.path().join("cache"),
    );
    let art = ArtPipeline::new(Arc::new(|_url| Err(anyhow::anyhow!("mock offline"))));
    AppServices {
        api,
        audio,
        lyrics_overlay: None,
        win_shell: None,
        updater: None,
        paths,
        art,
    }
}

fn sample_track(id: i64, name: &str) -> Track {
    Track {
        id,
        name: name.into(),
        duration_ms: 215_000,
        artists: vec![Artist {
            id: 100 + id,
            name: format!("Artist {id}"),
            ..Default::default()
        }],
        album: Album {
            id: 200 + id,
            mid: String::new(),
            name: format!("Album {id}"),
            pic_url: String::new(),
        },
        ..Default::default()
    }
}

#[test]
fn radix_colors_and_theme_resolution() {
    assert!(!resolve_dark_theme(AppearanceMode::Light, true));
    assert!(resolve_dark_theme(AppearanceMode::Dark, false));
    assert!(resolve_dark_theme(AppearanceMode::System, true));
    assert!(!resolve_dark_theme(AppearanceMode::System, false));

    let light = Palette::for_dark(false);
    let dark = Palette::for_dark(true);
    assert!(!light.dark);
    assert!(dark.dark);
    assert_eq!(light.bg, radix_sage(false, 1));
    assert_eq!(dark.bg, radix_sage(true, 1));
    assert_eq!(light.accent, radix_green(false, 9));
    assert_eq!(dark.danger, radix_red(true, 11));
    assert_eq!(radix_red(true, 9).a, 1.0);
    assert_eq!(light.amber, radix_amber(false, 11));
    assert_ne!(radix_gray(false, 1), radix_gray(true, 1));

    // Step 9 decorative colors & alpha endpoints.
    assert!(radix_pink_9().a > 0.99);
    assert!(radix_orange_9().a > 0.99);
    assert!(radix_purple_9().a > 0.99);
    assert!(radix_cyan_9().a > 0.99);
    assert!(radix_blue_9().a > 0.99);
    assert!((radix_black(1).a - 0.05).abs() < 0.01);
    assert!((radix_black(12).a - 0.95).abs() < 0.01);
    assert!((radix_white(12).a - 0.95).abs() < 0.01);

    let sp_solid: SidebarPalette = light.sidebar_colors("solid");
    let sp_acrylic: SidebarPalette = light.sidebar_colors("acrylic");
    assert_ne!(sp_solid.hover_fill, sp_acrylic.hover_fill);
}

#[test]
fn music_font_script_splitting_and_lyrics_language() {
    assert_eq!(music_language("夜に駆ける"), MusicLang::Ja);
    assert_eq!(music_language("Dynamite"), MusicLang::Default);
    assert_eq!(music_language("사랑인가 봐"), MusicLang::Ko);

    let spans = music_spans("夜に駆ける (日本語) · 사랑", true);
    assert_eq!(
        spans,
        vec![
            MusicSpan {
                text: "夜に駆ける ".into(),
                lang: MusicLang::Ja,
                boost_weight: true,
            },
            MusicSpan {
                text: "(".into(),
                lang: MusicLang::Default,
                boost_weight: false,
            },
            MusicSpan {
                text: "日本語".into(),
                lang: MusicLang::Default,
                boost_weight: false,
            },
            MusicSpan {
                text: ")".into(),
                lang: MusicLang::Default,
                boost_weight: false,
            },
            MusicSpan {
                text: " ".into(),
                lang: MusicLang::Default,
                boost_weight: false,
            },
            MusicSpan {
                text: "·".into(),
                lang: MusicLang::Default,
                boost_weight: false,
            },
            MusicSpan {
                text: " 사랑".into(),
                lang: MusicLang::Ko,
                boost_weight: true,
            },
        ]
    );

    let ja_lines = vec![
        LyricLine {
            text: "作词：Tester".into(),
            ..Default::default()
        },
        LyricLine {
            text: "昨日見た夢".into(),
            ..Default::default()
        },
    ];
    assert_eq!(original_lyrics_language(&ja_lines), MusicLang::Ja);

    let ko_lines = vec![LyricLine {
        text: "오늘 밤".into(),
        ..Default::default()
    }];
    assert_eq!(original_lyrics_language(&ko_lines), MusicLang::Default);

    let en_lines = vec![LyricLine {
        text: "Plain English".into(),
        ..Default::default()
    }];
    assert_eq!(original_lyrics_language(&en_lines), MusicLang::Default);
}

#[test]
fn artwork_animated_webp_first_frame_and_render_image() {
    let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("app")
        .join("animated.webp");
    let bytes = std::fs::read(&fixture_path).expect("read fixtures/app/animated.webp");

    // Extract static first frame from animated WebP.
    let frame_png = first_webp_frame(&bytes).expect("extract first frame from animated.webp");
    let cow = still_cover(&bytes);
    assert_eq!(cow.as_ref(), frame_png.as_slice());

    // Scale into 24x24 RenderImage (BGRA).
    let decoded = decode_cover_to_render_image(&bytes, 24, true).expect("decode animated.webp");
    let size = decoded.image.size(0);
    assert!(size.width <= gpui::DevicePixels(24));
    assert!(size.height <= gpui::DevicePixels(24));
    assert!(decoded.image.as_bytes(0).is_some_and(|b| !b.is_empty()));
    assert!(decoded.tint.is_some());
}

#[test]
fn artwork_sized_cover_url_and_lru_eviction() {
    assert_eq!(
        sized_cover_url(
            "https://y.gtimg.cn/music/photo_new/T002R300x300M000xyz.jpg",
            120
        ),
        "https://y.gtimg.cn/music/photo_new/T002R150x150M000xyz.jpg"
    );
    assert_eq!(
        sized_cover_url(
            "https://y.gtimg.cn/music/photo_new/T002R300x300M000xyz.jpg",
            480
        ),
        "https://y.gtimg.cn/music/photo_new/T002R500x500M000xyz.jpg"
    );
    assert_eq!(
        sized_cover_url("https://example.com/custom.jpg", 180),
        "https://example.com/custom.jpg"
    );

    // LRU memory budget eviction + drain_evicted_images.
    let art = ArtPipeline::new(Arc::new(|_| Err(anyhow::anyhow!("unused"))));
    art.set_limit_bytes(4096);

    let png = {
        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([255, 0, 0, 255]),
        ));
        let mut buf = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    };
    let render_img = crate::artwork::decode_bytes_to_render_image(&png).unwrap();

    for i in 0..3 {
        art.insert_for_test(
            format!("key-{i}"),
            DecodedArt {
                image: Arc::clone(&render_img),
                raw_bytes: Arc::new(png.clone()),
                tint: None,
                byte_size: 2048,
                last_used: Instant::now(),
            },
        );
    }

    assert!(!art.contains_key_for_test("key-0"));
    assert!(!art.contains_key_for_test("key-1"));
    assert!(art.contains_key_for_test("key-2"));
    let evicted = art.drain_evicted_images();
    assert_eq!(evicted.len(), 2);
}

#[test]
fn artwork_route_epoch_cancels_non_pinned_only() {
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    let gate_rx = Arc::new(parking_lot::Mutex::new(gate_rx));
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_cl = Arc::clone(&calls);

    let art = ArtPipeline::new(Arc::new(move |_url| {
        calls_cl.fetch_add(1, Ordering::SeqCst);
        let _ = gate_rx.lock().recv_timeout(Duration::from_millis(500));
        Err(anyhow::anyhow!("aborted"))
    }));

    assert!(art.get_or_request("https://p1.music.126.net/a.jpg", 120, false, false).is_none());
    assert!(art.get_or_request("https://p1.music.126.net/pinned.jpg", 120, false, true).is_none());

    let before = art.active_in_flight_keys();
    assert_eq!(before.len(), 2);

    let next_epoch = art.advance_route_epoch();
    assert_eq!(next_epoch, 2);

    let after = art.active_in_flight_keys();
    assert_eq!(after.len(), 1);
    assert!(after.iter().any(|k| k.contains("pinned.jpg")));

    let _ = gate_tx.send(());
    let _ = gate_tx.send(());
    let _ = calls.load(Ordering::Relaxed);
}

#[test]
fn song_shelf_pager_and_beijing_daily_renewal() {
    let mut pager = SongShelfPager::default();
    pager.layout(7, 3);
    assert_eq!(pager.pages(), 3);
    assert_eq!(pager.start(), 0);
    assert!(pager.move_page(1));
    assert_eq!(pager.start(), 3);
    assert!(pager.move_page(1));
    assert_eq!(pager.start(), 4);
    assert!(!pager.move_page(1));

    // Re-layout from smaller page size preserves anchor item.
    pager.layout(7, 2);
    assert_eq!(pager.page, 2);

    // 2026-12-16 15:59 UTC == 23:59 CST (Dec 16), 16:01 UTC == 00:01 CST (Dec 17).
    let before_midnight_utc = Utc.with_ymd_and_hms(2026, 12, 16, 15, 59, 0).unwrap();
    let after_midnight_utc = Utc.with_ymd_and_hms(2026, 12, 16, 16, 1, 0).unwrap();
    assert!(daily_renewed(before_midnight_utc, after_midnight_utc));
    assert!(!daily_renewed(after_midnight_utc, after_midnight_utc));
}

#[gpui::test]
fn app_model_navigation_history_and_scroll_cache(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let services = make_test_services(&tmp);
    let model = cx.update(|cx| build_app_model(services, Settings::default(), cx));

    cx.update(|cx| {
        model.update(cx, |m, cx| {
            assert!(matches!(m.route, Route::Home));
            assert!(!m.can_go_back());

            let _home_handle = m.list_scroll_handle(&Route::Home);
            m.open_route(Route::DailyRecommend, cx);
            assert!(matches!(m.route, Route::DailyRecommend));
            assert!(m.can_go_back());

            m.open_route(
                Route::Artist {
                    id: 77,
                    tab: ArtistTab::Hot,
                },
                cx,
            );
            m.replace_route_tab(
                Route::Artist {
                    id: 77,
                    tab: ArtistTab::Albums,
                },
                cx,
            );
            assert!(matches!(
                m.route,
                Route::Artist {
                    id: 77,
                    tab: ArtistTab::Albums
                }
            ));

            assert!(m.go_back(cx));
            assert!(matches!(m.route, Route::DailyRecommend));
            assert!(m.go_back(cx));
            assert!(matches!(m.route, Route::Home));
            assert!(!m.go_back(cx));

            // Same route returns handle cleanly.
            let _home_handle_again = m.list_scroll_handle(&Route::Home);

            // Root switch clears backstack.
            m.open_route(Route::Album { id: 99 }, cx);
            assert!(m.can_go_back());
            m.switch_root(Route::PlaylistPlaza, cx);
            assert!(!m.can_go_back());
            assert!(matches!(m.route, Route::PlaylistPlaza));
        });
    });

    // Bounded LRU PageScrollCache eviction check.
    let mut cache = PageScrollCache::new(2);
    let _ = cache.list_handle(&Route::Home);
    let _ = cache.list_handle(&Route::DailyRecommend);
    assert_eq!(cache.len(), 2);
    let _ = cache.list_handle(&Route::TopCharts);
    assert_eq!(cache.len(), 2);
}

#[gpui::test]
fn search_matching_mine_playlists_and_suggestions(cx: &mut TestAppContext) {
    let mine = vec![
        Playlist {
            id: 1,
            name: "深夜纯音乐".into(),
            tracks: vec![sample_track(10, "深夜星辰"), sample_track(11, "Morning")],
            ..Default::default()
        },
        Playlist {
            id: 2,
            name: "跑步节奏歌单".into(),
            ..Default::default()
        },
    ];
    let (matched_tracks, pl_map) = match_mine_playlists(&mine, "深夜");
    assert_eq!(matched_tracks.len(), 1);
    assert_eq!(matched_tracks[0].id, 10);
    assert_eq!(pl_map.get(&10).map(|v| v[0].0), Some(1));

    let suggestions = Suggestions {
        songs: vec![sample_track(11, "夜曲")],
        albums: vec![AlbumProfile {
            album: Album {
                id: 22,
                mid: String::new(),
                name: "十一月的萧邦".into(),
                pic_url: String::new(),
            },
            ..Default::default()
        }],
        artists: vec![Artist {
            id: 33,
            name: "周杰伦".into(),
            ..Default::default()
        }],
        playlists: vec![Playlist {
            id: 44,
            name: "华语经典".into(),
            ..Default::default()
        }],
        order: vec![
            "songs".into(),
            "artists".into(),
            "albums".into(),
            "playlists".into(),
        ],
    };
    let list = build_suggestion_list(&suggestions);
    assert_eq!(list.len(), 4);

    let tmp = tempfile::tempdir().unwrap();
    let services = make_test_services(&tmp);
    let model = cx.update(|cx| build_app_model(services, Settings::default(), cx));

    cx.update(|cx| {
        model.update(cx, |m, cx| {
            m.account.update(cx, |acc, _cx| {
                acc.profile = Some(Profile {
                    user_id: 9001,
                    nickname: "Tester".into(),
                    avatar_url: String::new(),
                });
                acc.mine = mine.clone();
            });
            m.submit_search("深夜".into(), cx);
            assert!(matches!(
                m.route,
                Route::Search {
                    tab: SearchTab::Overview,
                    ..
                }
            ));
            assert_eq!(
                m.settings.read(cx).settings.search_history.first().map(String::as_str),
                Some("深夜")
            );
            let _ = SearchResult::default();
            let _ = SearchSource::Auto;
        });
    });
}

#[gpui::test]
fn player_queue_repeat_shuffle_and_settings_persistence(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let services = make_test_services(&tmp);
    let model = cx.update(|cx| build_app_model(services, Settings::default(), cx));

    let t1 = sample_track(1, "Track 1");
    let t2 = sample_track(2, "Track 2");
    let t3 = sample_track(3, "Track 3");

    cx.update(|cx| {
        model.update(cx, |m, cx| {
            m.play_tracks(vec![t1.clone(), t2.clone(), t3.clone()], 0, cx);
            {
                let p = m.player.read(cx);
                assert_eq!(p.snapshot.queue.len(), 3);
                assert_eq!(p.snapshot.current.as_ref().map(|t| t.id), Some(1));
                assert!(p.snapshot.playing);
            }

            m.player.update(cx, |p, cx| {
                p.toggle_play(cx);
                assert!(!p.snapshot.playing);
                p.toggle_shuffle(cx);
                assert!(p.snapshot.shuffle);
                p.cycle_repeat(cx);
                assert_eq!(p.snapshot.repeat, RepeatMode::All);
                p.cycle_repeat(cx);
                assert_eq!(p.snapshot.repeat, RepeatMode::One);
                p.remove_from_queue(1, cx);
                assert_eq!(p.snapshot.queue.len(), 2);
            });

            // Settings updates & persistence file creation.
            m.settings.update(cx, |s, cx| {
                s.set_appearance(AppearanceMode::Dark, cx);
                s.set_quality("flac", cx);
                s.set_volume_balance(VolumeBalanceMode::Standard, cx);
                s.set_progress_effect(ProgressEffect::Squiggly, cx);
                s.set_lyrics_mode(LyricsMode::Desktop, cx);
                s.set_stage_style("partita", cx);
                s.set_stage_sparks(true, cx);
                s.set_lyrics_font_size(34.0, cx);
                assert!(s.is_dark());
                assert_eq!(s.settings.stage_style, "partita");
                assert!(s.settings.stage_sparks);
                assert!((s.settings.lyrics_font_size - 34.0).abs() < 0.01);
            });
        });
    });

    // Account optimistic like toggle updates liked_ids when signed in.
    cx.update(|cx| {
        model.update(cx, |m, cx| {
            m.account.update(cx, |acc, cx| {
                acc.profile = Some(Profile {
                    user_id: 77,
                    nickname: "Tester".into(),
                    avatar_url: String::new(),
                });
                acc.liked_ids = HashSet::new();
                acc.toggle_like_track(&t1, cx);
                assert!(acc.is_liked(t1.id));
                acc.toggle_like_track(&t1, cx);
                assert!(!acc.is_liked(t1.id));
            });
        });
    });
}

#[gpui::test]
fn headless_root_view_render_across_routes_and_stage(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let services = make_test_services(&tmp);
    let model = cx.update(|cx| {
        register_key_bindings(cx);
        build_app_model(services, Settings::default(), cx)
    });

    let t1 = sample_track(101, "晴天");
    let t2 = sample_track(102, "七里香");
    cx.update(|cx| {
        model.update(cx, |m, cx| {
            m.play_tracks(vec![t1, t2], 0, cx);
        });
    });

    let (view, visual_cx) = cx.add_window_view(|_, cx| LiltRootView::new(model.clone(), cx));
    visual_cx.run_until_parked();

    // Navigate across multiple business pages & toggle overlays + StageView cleanly.
    for route in [
        Route::DailyRecommend,
        Route::RecommendedPlaylists,
        Route::PlaylistPlaza,
        Route::TopCharts,
        Route::PersonalRoam,
        Route::Search {
            query: "周杰伦".into(),
            tab: SearchTab::Songs,
        },
        Route::Settings,
        Route::Home,
    ] {
        view.update(visual_cx, |root, cx| {
            root.model.update(cx, |m, cx| m.open_route(route.clone(), cx));
        });
        visual_cx.run_until_parked();
    }

    // Open NowPlaying StageView & close via PlayerEntity.
    view.update(visual_cx, |root, cx| {
        root.model.update(cx, |m, cx| {
            m.player.update(cx, |p, cx| {
                p.now_playing_open = true;
                cx.notify();
            });
        });
    });
    visual_cx.run_until_parked();

    view.read_with(visual_cx, |root, cx| {
        assert!(root.model.read(cx).player.read(cx).now_playing_open);
    });

    view.update(visual_cx, |root, cx| {
        root.model.update(cx, |m, cx| {
            m.player.update(cx, |p, cx| {
                p.now_playing_open = false;
                cx.notify();
            });
        });
    });
    visual_cx.run_until_parked();

    // Focus root view so GPUI dispatches key/action bindings cleanly.
    visual_cx.update(|window, cx| {
        let fh = view.read(cx).focus_handle.clone();
        fh.focus(window, cx);
    });
    visual_cx.run_until_parked();

    // Keyboard shortcuts dispatch smoke check.
    visual_cx.dispatch_action(crate::app_view::ToggleNowPlaying);
    visual_cx.run_until_parked();
    view.read_with(visual_cx, |root, cx| {
        assert!(root.model.read(cx).player.read(cx).now_playing_open);
    });
    visual_cx.dispatch_action(crate::app_view::EscapeAction);
    visual_cx.run_until_parked();
    view.read_with(visual_cx, |root, cx| {
        assert!(!root.model.read(cx).player.read(cx).now_playing_open);
    });
    visual_cx.dispatch_action(crate::app_view::FocusSearch);
    visual_cx.run_until_parked();
    view.read_with(visual_cx, |root, cx| {
        assert!(matches!(root.model.read(cx).route, Route::Search { .. }));
    });
}

#[gpui::test]
fn stage_view_button_clicks_and_observers_no_reentrancy(cx: &mut TestAppContext) {
    use crate::state::{
        AccountEntity, AppModel, HomeEntity, LibraryEntity, PlayerEntity, SearchEntity,
        SettingsEntity,
    };

    let tmp = tempfile::tempdir().unwrap();
    let services = make_test_services(&tmp);
    let model = cx.update(|cx| {
        register_key_bindings(cx);
        let account = cx.new(|_| AccountEntity::new(Arc::clone(&services.api)));
        let home = cx.new(|_| HomeEntity::new(Arc::clone(&services.api)));
        let library = cx.new(|_| LibraryEntity::new(Arc::clone(&services.api)));
        let search = cx.new(|_| SearchEntity::new(Arc::clone(&services.api)));
        let player = cx.new(|_| {
            PlayerEntity::new(
                Arc::clone(&services.audio),
                Arc::clone(&services.api),
                None,
                None,
            )
        });
        let settings = cx.new(|_| {
            SettingsEntity::new(
                Settings::default(),
                services.paths.clone(),
                Arc::clone(&services.audio),
                None,
                None,
            )
        });
        cx.new(|_| AppModel::new(services, account, home, library, search, player, settings))
    });

    let t1 = sample_track(201, "反方向的钟");
    let t2 = sample_track(202, "可爱女人");
    cx.update(|cx| {
        model.update(cx, |m, cx| {
            m.play_tracks(vec![t1, t2], 0, cx);
        });
    });

    let (view, visual_cx) = cx.add_window_view(|_, cx| LiltRootView::new(model.clone(), cx));
    visual_cx.run_until_parked();

    // Attach extra observers on stage + player to ensure observer fan-out never double-leases.
    let observer_hits = Arc::new(AtomicUsize::new(0));
    let hits_stage = Arc::clone(&observer_hits);
    let hits_player = Arc::clone(&observer_hits);
    let _obs = visual_cx.update(|_window, cx| {
        let stage = view.read(cx).stage.clone();
        let player = view.read(cx).model.read(cx).player.clone();
        let s1 = cx.observe(&stage, move |_, _| {
            hits_stage.fetch_add(1, Ordering::Relaxed);
        });
        let s2 = cx.observe(&player, move |_, _| {
            hits_player.fetch_add(1, Ordering::Relaxed);
        });
        (s1, s2)
    });

    // Click bottom player bar cover to open StageView via real GPUI mouse click.
    let open_bounds = visual_cx
        .debug_bounds("player-bar-open-stage")
        .expect("player-bar-open-stage bounds present");
    visual_cx.simulate_click(open_bounds.center(), Modifiers::none());
    visual_cx.run_until_parked();
    view.read_with(visual_cx, |root, cx| {
        assert!(root.model.read(cx).player.read(cx).now_playing_open);
        assert!(root.stage.read(cx).is_open());
    });

    // Snap StageView transition + reveal quiet_hover so header collapse button is rendered.
    view.update(visual_cx, |root, cx| {
        root.stage.update(cx, |s, cx| {
            s.transition.snap(true);
            s.quiet_hover.set_pointer_inside(true);
            s.quiet_hover.step(Instant::now(), true);
            cx.notify();
        });
    });
    visual_cx.run_until_parked();

    visual_cx.update(|window, cx| {
        let fh = view.read(cx).focus_handle.clone();
        fh.focus(window, cx);
    });
    visual_cx.run_until_parked();

    // Toggle play/pause and switch stage panes (Queue, Wall, Stage, Lyrics) while open & observed.
    visual_cx.dispatch_action(crate::app_view::TogglePlayPause);
    visual_cx.run_until_parked();
    view.read_with(visual_cx, |root, cx| {
        assert!(!root.model.read(cx).player.read(cx).snapshot.playing);
    });

    visual_cx.dispatch_action(crate::app_view::SelectStagePane3);
    visual_cx.run_until_parked();
    view.read_with(visual_cx, |root, cx| {
        assert_eq!(root.stage.read(cx).active_pane(), lilt_stage::StagePane::Queue);
    });

    visual_cx.dispatch_action(crate::app_view::SelectStagePane4);
    visual_cx.run_until_parked();
    view.read_with(visual_cx, |root, cx| {
        assert_eq!(root.stage.read(cx).active_pane(), lilt_stage::StagePane::Wall);
    });

    visual_cx.dispatch_action(crate::app_view::SelectStagePane2);
    visual_cx.run_until_parked();
    view.read_with(visual_cx, |root, cx| {
        assert_eq!(root.stage.read(cx).active_pane(), lilt_stage::StagePane::Stage);
    });

    visual_cx.dispatch_action(crate::app_view::SelectStagePane1);
    visual_cx.run_until_parked();

    // Click StageView Collapse button (`np-collapse-btn` at top-left header: x=20..54, y=11..41)
    // -> StageAction::Close -> PlayerEntity -> observer -> StageView without double-lease panic.
    visual_cx.simulate_click(gpui::point(gpui::px(37.0), gpui::px(26.0)), Modifiers::none());
    visual_cx.run_until_parked();

    view.read_with(visual_cx, |root, cx| {
        assert!(!root.model.read(cx).player.read(cx).now_playing_open);
        assert!(!root.stage.read(cx).is_open());
    });
    assert!(observer_hits.load(Ordering::Relaxed) > 0);
}
