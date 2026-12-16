#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod session_store;

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    px, size, App, AppContext, Bounds, QuitMode, TitlebarOptions, WindowBounds, WindowHandle,
    WindowOptions, WindowVisibility,
};
use lilt_core::{
    load_window_states, migrate_window_states, save_window_states, AppPaths, AudioEngine,
    LyricsMode, LyricsOverlayBridge, MediaCommand, MusicApi, PlaybackSnapshot, Settings,
    TrayCommand, UpdateRelease, UpdateState, UpdaterService, WinShellBridge, WindowState,
};
use lilt_player::{Cache, LiltPlayer};
use lilt_qqmusic::QqMusicApi;
use lilt_ui::{build_app_model, register_key_bindings, AppServices, LiltRootView};
use lilt_updater::{GithubUpdater, UpdateScheduler, UpdaterConfig};
use lilt_win_shell::desktop_lyrics::DesktopLyricsAction;
use lilt_win_shell::{LyricsOverlayImpl, WinShellImpl};
use parking_lot::Mutex;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tracing::{info, warn};

use crate::session_store::{build_art_pipeline, SessionStore};

const APP_IDENTIFIER: &str = "dev.amamiya.qqmusic";
const MAIN_WINDOW_KEY: &str = "main";
const DESKTOP_LYRICS_WINDOW_KEY: &str = "desktop-lyrics";
const SESSION_SAVE_INTERVAL: Duration = Duration::from_secs(30);

enum ShellEvent {
    Tray(TrayCommand),
    DesktopAction(DesktopLyricsAction),
    DesktopBoundsSettled(WindowState),
    SystemThemeChanged(bool),
    UnlockDesktopFromTray,
}

struct DesktopRuntime {
    paths: AppPaths,
    settings: Settings,
    window_states: Arc<Mutex<BTreeMap<String, WindowState>>>,
    api: Arc<QqMusicApi>,
    player: Arc<LiltPlayer>,
    cache: Arc<Cache>,
    lyrics_overlay: Arc<LyricsOverlayImpl>,
    win_shell: Arc<WinShellImpl>,
    updater: Arc<GithubUpdater>,
    session_store: Arc<SessionStore>,
    rt: tokio::runtime::Runtime,
    shell_rx: async_channel::Receiver<ShellEvent>,
}

fn build_desktop_runtime(paths: AppPaths) -> anyhow::Result<Option<DesktopRuntime>> {
    paths.migrate_legacy_data_dirs();
    let _ = migrate_window_states(&paths.window_state_path());

    let mut settings = Settings::load_from_file(&paths.settings_path())?;
    settings.normalize_lyrics();

    let window_states = Arc::new(Mutex::new(
        load_window_states(&paths.window_state_path()).unwrap_or_default(),
    ));

    let (shell_tx, shell_rx) = async_channel::unbounded::<ShellEvent>();

    // Forward media commands from WinShell (thumbnail bar) & LyricsOverlay directly to LiltPlayer.
    let player_slot: Arc<Mutex<Option<Arc<LiltPlayer>>>> = Arc::new(Mutex::new(None));
    let on_media_shell = Arc::clone(&player_slot);
    let on_media: Arc<dyn Fn(MediaCommand) + Send + Sync> = Arc::new(move |cmd| {
        if let Some(p) = on_media_shell.lock().as_ref() {
            p.handle_media_command(cmd);
        }
    });

    let tx_tray = shell_tx.clone();
    let tx_theme = shell_tx.clone();
    let tx_unlock = shell_tx.clone();
    let win_shell = Arc::new(
        WinShellImpl::new(
            Arc::clone(&on_media),
            Arc::new(move |cmd| {
                let _ = tx_tray.try_send(ShellEvent::Tray(cmd));
            }),
        )
        .with_theme_callback(Arc::new(move |dark| {
            let _ = tx_theme.try_send(ShellEvent::SystemThemeChanged(dark));
        }))
        .with_unlock_callback(Arc::new(move || {
            let _ = tx_unlock.try_send(ShellEvent::UnlockDesktopFromTray);
        })),
    );

    if !win_shell.acquire_single_instance(APP_IDENTIFIER)? {
        info!("another Lilt instance is already running; exiting");
        return Ok(None);
    }

    let tx_action = shell_tx.clone();
    let tx_bounds = shell_tx.clone();
    let lyrics_overlay = Arc::new(
        LyricsOverlayImpl::new(on_media).with_desktop_callbacks(
            Arc::new(move |action| {
                let _ = tx_action.try_send(ShellEvent::DesktopAction(action));
            }),
            Arc::new(move |bounds| {
                let _ = tx_bounds.try_send(ShellEvent::DesktopBoundsSettled(bounds));
            }),
        ),
    );
    if let Some(dl_bounds) = window_states.lock().get(DESKTOP_LYRICS_WINDOW_KEY).copied() {
        lyrics_overlay.restore_desktop_bounds(dl_bounds);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .thread_name("lilt-tokio")
        .build()?;

    let api = Arc::new(QqMusicApi::new());
    let cache_dir = paths.song_cache_dir(&settings);
    let cache_limit = (settings.cache_mb.max(0) as u64).saturating_mul(1024 * 1024);
    let cache = Cache::new(cache_dir, cache_limit);

    let player = LiltPlayer::with_default_audio(
        rt.handle().clone(),
        Arc::clone(&api) as Arc<dyn MusicApi>,
        Some(Arc::clone(&cache)),
        &settings,
    );
    *player_slot.lock() = Some(Arc::clone(&player));

    let updater = Arc::new(GithubUpdater::with_default_client(UpdaterConfig::default())?);
    updater.clean_leftovers();

    let session_store = Arc::new(SessionStore::new(paths.session_path()));

    Ok(Some(DesktopRuntime {
        paths,
        settings,
        window_states,
        api,
        player,
        cache,
        lyrics_overlay,
        win_shell,
        updater,
        session_store,
        rt,
        shell_rx,
    }))
}

fn extract_hwnd(window: &gpui::Window) -> Option<isize> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

#[cfg(target_os = "windows")]
fn show_main_hwnd(hwnd_raw: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };
    let hwnd = HWND(hwnd_raw as *mut _);
    if hwnd.is_invalid() {
        return;
    }
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(target_os = "windows")]
fn hide_main_hwnd(hwnd_raw: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    let hwnd = HWND(hwnd_raw as *mut _);
    if hwnd.is_invalid() {
        return;
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

#[cfg(not(target_os = "windows"))]
fn show_main_hwnd(_hwnd_raw: isize) {}

#[cfg(not(target_os = "windows"))]
fn hide_main_hwnd(_hwnd_raw: isize) {}

fn sync_tray_from_state(
    win_shell: &WinShellImpl,
    playing: bool,
    settings: &Settings,
) {
    win_shell.set_desktop_locked_state(settings.desktop_lyrics_locked);
    let _ = win_shell.update_tray_state(
        playing,
        settings.lyrics_enabled(),
        settings.effective_lyrics_mode(),
    );
}

#[derive(Default)]
struct CoverSyncState {
    cur_url: String,
    sent_url: String,
}

fn sync_overlay_cover(
    state: &Mutex<CoverSyncState>,
    snap: &PlaybackSnapshot,
    art: &Arc<lilt_ui::ArtPipeline>,
    overlay: &LyricsOverlayImpl,
) {
    let url = snap
        .current
        .as_ref()
        .map(|t| t.album.pic_url.clone())
        .unwrap_or_default();
    let mut guard = state.lock();
    if guard.cur_url != url {
        guard.cur_url = url.clone();
        guard.sent_url.clear();
    }
    if url.is_empty() {
        if guard.sent_url != "__none__" {
            guard.sent_url = "__none__".to_string();
            let _ = overlay.set_cover_image(None);
        }
    } else if guard.sent_url != url {
        if let Some(decoded) = art.get_or_request(&url, 256, true, true) {
            guard.sent_url = url;
            let _ = overlay.set_cover_image(Some(decoded.raw_bytes.as_slice()));
        }
    }
}

fn restore_main_window(
    hwnd_slot: &Mutex<Option<isize>>,
    win_slot: &Mutex<Option<WindowHandle<LiltRootView>>>,
    stage_slot: &Mutex<Option<gpui::WeakEntity<lilt_stage::StageView>>>,
    cx: &mut App,
) {
    if let Some(hwnd_raw) = *hwnd_slot.lock() {
        show_main_hwnd(hwnd_raw);
    }
    if let Some(wh) = *win_slot.lock() {
        let stage_weak = stage_slot.lock().clone();
        let _ = wh.update(cx, |_, window, cx| {
            window.activate_window();
            window.defer(cx, move |window, cx| {
                if let Some(st) = stage_weak.as_ref().and_then(|w| w.upgrade()) {
                    st.update(cx, |sv, cx| {
                        sv.set_window_hidden(false, Some(window), cx);
                    });
                }
            });
        });
    }
}

fn persist_window_state(
    paths: &AppPaths,
    window_states: &Mutex<BTreeMap<String, WindowState>>,
    win_shell: &WinShellImpl,
    hwnd: Option<isize>,
) {
    let mut map = window_states.lock();
    if let Some(hwnd_raw) = hwnd {
        let prev = map.get(MAIN_WINDOW_KEY).copied();
        if let Ok(captured) = win_shell.capture_window_bounds(hwnd_raw, prev.as_ref()) {
            map.insert(MAIN_WINDOW_KEY.to_string(), captured);
        }
    }
    if let Err(err) = save_window_states(&paths.window_state_path(), &map) {
        warn!(error = %err, "failed saving window-state.json");
    }
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let paths = AppPaths::resolve()?;
    let Some(runtime) = build_desktop_runtime(paths)? else {
        return Ok(());
    };

    let DesktopRuntime {
        paths,
        settings,
        window_states,
        api,
        player,
        cache,
        lyrics_overlay,
        win_shell,
        updater,
        session_store,
        rt,
        shell_rx,
    } = runtime;

    let art = build_art_pipeline(rt.handle().clone(), Some(Arc::clone(&cache)));

    // Restore session.json off the UI thread at startup.
    let restore_store = Arc::clone(&session_store);
    let restore_player = Arc::clone(&player);
    rt.spawn(async move {
        if let Ok(Some(session)) = tokio::task::spawn_blocking(move || restore_store.load()).await {
            restore_player.restore_session(session);
        }
    });

    // Periodic 30s session save while playing.
    let periodic_store = Arc::clone(&session_store);
    let periodic_player = Arc::clone(&player);
    rt.spawn(async move {
        let mut ticker = tokio::time::interval(SESSION_SAVE_INTERVAL);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            if periodic_player.snapshot().playing {
                let store = Arc::clone(&periodic_store);
                let pl = Arc::clone(&periodic_player);
                let _ = tokio::task::spawn_blocking(move || store.flush_from_engine(pl.as_ref()))
                    .await;
            }
        }
    });

    // Background update scheduler (10s after launch, hourly, and on WM_POWERBROADCAST resume).
    let (upd_tx, upd_rx) = async_channel::unbounded::<UpdateRelease>();
    let scheduler = {
        let _guard = rt.enter();
        Arc::new(Mutex::new(Some(UpdateScheduler::start(
            Arc::clone(&updater) as Arc<dyn UpdaterService>,
            Arc::new(move |release| {
                let _ = upd_tx.try_send(release);
            }),
        ))))
    };

    // Initialize tray and initial lyrics overlay state.
    let tray_ready = match win_shell.init_tray("Lilt") {
        Ok(()) => true,
        Err(err) => {
            warn!(error = %err, "failed to initialize system tray");
            false
        }
    };
    let dark_init = lilt_ui::resolve_dark_theme(
        settings.effective_appearance(),
        win_shell.system_uses_dark_theme(),
    );
    let _ = lyrics_overlay.set_dark_mode(dark_init);
    let _ = lyrics_overlay.sync_settings(&settings);
    sync_tray_from_state(&win_shell, false, &settings);

    let services = AppServices {
        api: Arc::clone(&api) as Arc<dyn MusicApi>,
        audio: Arc::clone(&player) as Arc<dyn AudioEngine>,
        lyrics_overlay: Some(Arc::clone(&lyrics_overlay) as Arc<dyn LyricsOverlayBridge>),
        win_shell: Some(Arc::clone(&win_shell) as Arc<dyn WinShellBridge>),
        updater: Some(Arc::clone(&updater) as Arc<dyn UpdaterService>),
        paths: paths.clone(),
        art: Arc::clone(&art),
    };

    #[cfg(target_os = "windows")]
    let platform = Rc::new(
        gpui_platform_windows::WindowsPlatform::new(false)
            .expect("failed to initialize GPUI WindowsPlatform"),
    );

    #[cfg(target_os = "windows")]
    gpui::Application::with_platform(platform)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            register_key_bindings(cx);

            let model = build_app_model(services.clone(), settings.clone(), cx);
            let main_bounds = Bounds::centered(None, size(px(1180.0), px(780.0)), cx);

            let main_hwnd_slot: Arc<Mutex<Option<isize>>> = Arc::new(Mutex::new(None));
            let quitting = Arc::new(AtomicBool::new(false));
            let stage_slot: Arc<Mutex<Option<gpui::WeakEntity<lilt_stage::StageView>>>> =
                Arc::new(Mutex::new(None));
            let cover_sync_state: Arc<Mutex<CoverSyncState>> =
                Arc::new(Mutex::new(CoverSyncState::default()));

            let hwnd_for_open = Arc::clone(&main_hwnd_slot);
            let stage_for_open = Arc::clone(&stage_slot);
            let model_for_open = model.clone();
            let player_for_open = Arc::clone(&player);
            let shell_for_open = Arc::clone(&win_shell);
            let states_for_open = Arc::clone(&window_states);
            let paths_for_open = paths.clone();
            let store_for_open = Arc::clone(&session_store);
            let quitting_for_close = Arc::clone(&quitting);
            let cover_for_view = Arc::clone(&cover_sync_state);
            let art_for_view = Arc::clone(&art);
            let overlay_for_view = Arc::clone(&lyrics_overlay);

            let win_handle_slot: Arc<Mutex<Option<WindowHandle<LiltRootView>>>> =
                Arc::new(Mutex::new(None));
            let opening = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(main_bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Lilt".into()),
                        appears_transparent: true,
                        traffic_light_position: None,
                    }),
                    focus: true,
                    ..Default::default()
                },
                move |window, cx| {
                    let view = cx.new(|cx| LiltRootView::new(model_for_open.clone(), cx));
                    let fh = view.read(cx).focus_handle.clone();
                    fh.focus(window, cx);
                    *stage_for_open.lock() = Some(view.read(cx).stage.downgrade());

                    if let Some(hwnd) = extract_hwnd(window) {
                        *hwnd_for_open.lock() = Some(hwnd);
                        player_for_open.attach_window(hwnd);
                        if let Err(err) = shell_for_open.attach_main_window(hwnd) {
                            warn!(error = %err, "attach_main_window failed");
                        }
                        if let Some(saved_main) =
                            states_for_open.lock().get(MAIN_WINDOW_KEY).copied()
                        {
                            if let Err(err) =
                                shell_for_open.restore_window_bounds(hwnd, &saved_main)
                            {
                                warn!(error = %err, "restore_window_bounds failed");
                            }
                        }
                    }

                    // Trim StageView VRAM + IDXGIDevice3::Trim() whenever GPUI window hides/minimizes.
                    // Defer StageView updates so Win32 visibility callbacks cannot double-lease StageView.
                    let stage_vis = view.read(cx).stage.downgrade();
                    let vis_sub = window.observe_window_visibility(move |vis, window, cx| {
                        let hidden = vis == WindowVisibility::Hidden;
                        let stage_vis = stage_vis.clone();
                        window.defer(cx, move |window, cx| {
                            if let Some(st) = stage_vis.upgrade() {
                                st.update(cx, |sv, cx| {
                                    sv.set_window_hidden(hidden, Some(window), cx);
                                });
                            }
                        });
                    });
                    std::mem::forget(vis_sub);

                    // Hide to tray on close unless quitOnClose is enabled (or tray unavailable).
                    let m_close = model_for_open.clone();
                    let shell_close = Arc::clone(&shell_for_open);
                    let states_close = Arc::clone(&states_for_open);
                    let paths_close = paths_for_open.clone();
                    let store_close = Arc::clone(&store_for_open);
                    let player_close = Arc::clone(&player_for_open);
                    let hwnd_close = Arc::clone(&hwnd_for_open);
                    let stage_close = view.read(cx).stage.downgrade();
                    let quit_flag = Arc::clone(&quitting_for_close);

                    window.on_window_should_close(cx, move |window, cx| {
                        if quit_flag.load(Ordering::Acquire) {
                            return true;
                        }
                        let hwnd = *hwnd_close.lock();
                        persist_window_state(
                            &paths_close,
                            &states_close,
                            &shell_close,
                            hwnd,
                        );
                        let _ = store_close.flush_from_engine(player_close.as_ref());

                        let quit_on_close =
                            m_close.read(cx).settings.read(cx).settings.quit_on_close;
                        if !quit_on_close && tray_ready {
                            if let Some(hwnd_raw) = hwnd {
                                hide_main_hwnd(hwnd_raw);
                            }
                            let stage_close = stage_close.clone();
                            window.defer(cx, move |window, cx| {
                                if let Some(st) = stage_close.upgrade() {
                                    st.update(cx, |sv, cx| {
                                        sv.set_window_hidden(true, Some(window), cx);
                                    });
                                }
                            });
                            return false;
                        }

                        quit_flag.store(true, Ordering::Release);
                        cx.quit();
                        true
                    });

                    // Sync decoded cache-miss covers to LyricsOverlayBridge when LiltRootView notifies.
                    let player_for_view_cover = Arc::clone(&player_for_open);
                    let view_cover_obs = cx.observe(&view, move |_, _| {
                        let snap = player_for_view_cover.snapshot();
                        sync_overlay_cover(
                            &cover_for_view,
                            &snap,
                            &art_for_view,
                            &overlay_for_view,
                        );
                    });
                    std::mem::forget(view_cover_obs);

                    view
                },
            );
            let win_slot_spawn = Arc::clone(&win_handle_slot);
            cx.spawn(async move |cx| {
                match opening.await {
                    Ok(wh) => {
                        *win_slot_spawn.lock() = Some(wh);
                    }
                    Err(err) => {
                        warn!(error = %err, "failed to open main window");
                        let _ = cx.update(|cx| cx.quit());
                    }
                }
            })
            .detach();

            // Keep tray state & overlay cover synchronized with PlayerEntity and SettingsEntity.
            let (player_ent, settings_ent) = {
                let m = model.read(cx);
                (m.player.clone(), m.settings.clone())
            };

            let shell_for_player = Arc::clone(&win_shell);
            let settings_for_player = settings_ent.clone();
            let art_for_player = Arc::clone(&art);
            let overlay_for_player = Arc::clone(&lyrics_overlay);
            let cover_for_player = Arc::clone(&cover_sync_state);

            let player_obs = cx.observe(&player_ent, move |p_ent, cx| {
                let snap = &p_ent.read(cx).snapshot;
                let set = &settings_for_player.read(cx).settings;
                sync_tray_from_state(&shell_for_player, snap.playing, set);
                sync_overlay_cover(&cover_for_player, snap, &art_for_player, &overlay_for_player);
            });
            std::mem::forget(player_obs);

            let shell_for_settings = Arc::clone(&win_shell);
            let player_for_settings = player_ent.clone();
            let settings_obs = cx.observe(&settings_ent, move |s_ent, cx| {
                let playing = player_for_settings.read(cx).snapshot.playing;
                sync_tray_from_state(&shell_for_settings, playing, &s_ent.read(cx).settings);
            });
            std::mem::forget(settings_obs);

            // Handle ShellEvents (Tray, DesktopLyricsAction, BoundsSettled, Theme) on GPUI main thread.
            let model_ev = model.clone();
            let player_ev = Arc::clone(&player);
            let overlay_ev = Arc::clone(&lyrics_overlay);
            let shell_ev = Arc::clone(&win_shell);
            let states_ev = Arc::clone(&window_states);
            let paths_ev = paths.clone();
            let hwnd_ev = Arc::clone(&main_hwnd_slot);
            let stage_ev = Arc::clone(&stage_slot);
            let quit_ev = Arc::clone(&quitting);
            let win_ev = Arc::clone(&win_handle_slot);

            cx.spawn(async move |cx| {
                while let Ok(ev) = shell_rx.recv().await {
                    let _ = cx.update(|cx| match ev {
                        ShellEvent::Tray(cmd) => match cmd {
                            TrayCommand::ShowMainWindow => {
                                restore_main_window(&hwnd_ev, &win_ev, &stage_ev, cx);
                            }
                            TrayCommand::TogglePlay => player_ev.toggle_play(),
                            TrayCommand::Next => player_ev.next(),
                            TrayCommand::Previous => player_ev.previous(),
                            TrayCommand::ToggleLyrics => {
                                model_ev.update(cx, |m, cx| {
                                    m.settings.update(cx, |s, cx| s.toggle_lyrics_enabled(cx));
                                });
                            }
                            TrayCommand::SwitchLyricsMode => {
                                model_ev.update(cx, |m, cx| {
                                    m.settings.update(cx, |s, cx| {
                                        let next = match s.settings.effective_lyrics_mode() {
                                            LyricsMode::Desktop => LyricsMode::Taskbar,
                                            LyricsMode::Taskbar => LyricsMode::Desktop,
                                        };
                                        s.set_lyrics_mode(next, cx);
                                    });
                                });
                            }
                            TrayCommand::CheckUpdates => {
                                restore_main_window(&hwnd_ev, &win_ev, &stage_ev, cx);
                                model_ev.update(cx, |m, cx| {
                                    m.open_route(lilt_ui::Route::Settings, cx);
                                    m.settings.update(cx, |s, cx| s.check_updates(cx));
                                });
                            }
                            TrayCommand::Quit => {
                                quit_ev.store(true, Ordering::Release);
                                cx.quit();
                            }
                        },
                        ShellEvent::DesktopAction(action) => {
                            model_ev.update(cx, |m, cx| {
                                m.settings.update(cx, |s, cx| {
                                    match action {
                                        DesktopLyricsAction::FontSizeChanged(px_val) => {
                                            s.settings.desktop_lyrics_font_size = px_val as f32;
                                            let _ = overlay_ev.sync_settings(&s.settings);
                                        }
                                        DesktopLyricsAction::LockedChanged(locked) => {
                                            s.settings.desktop_lyrics_locked = locked;
                                            let _ = overlay_ev.set_desktop_locked(locked);
                                        }
                                        DesktopLyricsAction::Closed => {
                                            s.settings.desktop_lyrics = false;
                                            let _ = overlay_ev.sync_settings(&s.settings);
                                        }
                                    }
                                    s.save();
                                    cx.notify();
                                });
                            });
                        }
                        ShellEvent::DesktopBoundsSettled(bounds) => {
                            let mut map = states_ev.lock();
                            map.insert(DESKTOP_LYRICS_WINDOW_KEY.to_string(), bounds);
                            let _ = save_window_states(&paths_ev.window_state_path(), &map);
                        }
                        ShellEvent::SystemThemeChanged(dark) => {
                            let playing = player_ev.snapshot().playing;
                            let s = model_ev.read(cx).settings.read(cx).settings.clone();
                            let effective_dark =
                                lilt_ui::resolve_dark_theme(s.effective_appearance(), dark);
                            let _ = overlay_ev.set_dark_mode(effective_dark);
                            sync_tray_from_state(&shell_ev, playing, &s);
                        }
                        ShellEvent::UnlockDesktopFromTray => {
                            model_ev.update(cx, |m, cx| {
                                m.settings.update(cx, |s, cx| {
                                    if s.settings.desktop_lyrics_locked {
                                        s.toggle_desktop_lyrics_locked(cx);
                                    }
                                });
                            });
                        }
                    });
                }
            })
            .detach();

            // Forward background UpdateScheduler hits into SettingsEntity.
            let model_upd = model.clone();
            cx.spawn(async move |cx| {
                while let Ok(release) = upd_rx.recv().await {
                    let _ = cx.update(|cx| {
                        model_upd.update(cx, |m, cx| {
                            m.settings.update(cx, |s, cx| {
                                s.update_release = Some(release.clone());
                                s.update_state = UpdateState::Available;
                                s.update_error = None;
                                cx.notify();
                            });
                            m.push_toast(format!("发现新版本 {}", release.version));
                            cx.notify();
                        });
                    });
                }
            })
            .detach();

            // Clean exit: save window state + session.json, stop scheduler/overlays/tray, fade out audio.
            let paths_quit = paths.clone();
            let states_quit = Arc::clone(&window_states);
            let shell_quit = Arc::clone(&win_shell);
            let overlay_quit = Arc::clone(&lyrics_overlay);
            let store_quit = Arc::clone(&session_store);
            let player_quit = Arc::clone(&player);
            let hwnd_quit = Arc::clone(&main_hwnd_slot);
            let sched_quit = Arc::clone(&scheduler);
            let model_quit = model.clone();

            let quit_sub = cx.on_app_quit(move |cx| {
                let fade = if model_quit.read(cx).settings.read(cx).settings.playback_fade {
                    lilt_audio::DEFAULT_FADE_DURATION
                } else {
                    Duration::ZERO
                };
                persist_window_state(
                    &paths_quit,
                    &states_quit,
                    &shell_quit,
                    *hwnd_quit.lock(),
                );
                let _ = store_quit.flush_from_engine(player_quit.as_ref());

                if let Some(s) = sched_quit.lock().take() {
                    drop(s);
                }
                overlay_quit.shutdown();
                shell_quit.shutdown();

                let p = Arc::clone(&player_quit);
                let rt_handle = rt.handle().clone();
                async move {
                    let _ = rt_handle
                        .spawn(async move {
                            let _ = p.shutdown(fade).await;
                        })
                        .await;
                }
            });
            std::mem::forget(quit_sub);
        });

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{AppContext, TestAppContext};
    use lilt_core::{AudioEngine, PlaybackSession, RepeatMode, Settings, Track};
    use lilt_player::Cache;
    use lilt_ui::{
        AccountEntity, AppModel, AppServices, CoverDiskCache, HomeEntity, LibraryEntity,
        LiltRootView, PlayerEntity, SearchEntity, SettingsEntity,
    };
    use tempfile::tempdir;

    use super::*;
    use crate::session_store::PlayerCoverCache;

    #[test]
    fn session_store_roundtrip_and_dedup() {
        let dir = tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("session.json"));
        assert!(store.load().is_none());

        let sess = PlaybackSession {
            queue: vec![Track {
                id: 42,
                name: "Test Song".into(),
                duration_ms: 210_000,
                ..Default::default()
            }],
            order: vec![0],
            at: 0,
            shuffle: false,
            repeat: RepeatMode::All,
            position: 15_000,
            radio: String::new(),
        };

        assert!(store.save_if_changed(&sess).unwrap());
        assert!(!store.save_if_changed(&sess).unwrap());

        let store2 = SessionStore::new(dir.path().join("session.json"));
        let loaded = store2.load().unwrap();
        assert_eq!(loaded, sess);
        assert!(!store2.save_if_changed(&sess).unwrap());
    }

    #[test]
    fn player_cover_cache_stores_reads_and_drops() {
        let dir = tempdir().unwrap();
        let cache = Cache::new(dir.path().join("songs"), 1024 * 1024);
        let adapter = PlayerCoverCache::new(cache);
        let url = "https://y.gtimg.cn/music/photo_new/T002R300x300M000abc.jpg";
        assert!(adapter.lookup_cover(url).is_none());
        assert!(adapter.keep_cover(url, b"fake-jpeg-bytes"));
        assert_eq!(adapter.lookup_cover(url).as_deref(), Some(b"fake-jpeg-bytes".as_slice()));
        adapter.drop_cover(url);
        assert!(adapter.lookup_cover(url).is_none());
    }

    #[gpui::test]
    fn phase2_wires_real_services_into_root_view_and_shuts_down(cx: &mut TestAppContext) {
        let dir = tempdir().unwrap();
        let paths = AppPaths::with_roots(dir.path().join("data"), dir.path().join("cache"));
        let settings = Settings::default();

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        let api = Arc::new(QqMusicApi::new());
        let cache = Cache::new(paths.song_cache_dir(&settings), 8 << 20);
        let player = LiltPlayer::with_default_audio(
            rt.handle().clone(),
            Arc::clone(&api) as Arc<dyn MusicApi>,
            Some(Arc::clone(&cache)),
            &settings,
        );
        let overlay = Arc::new(LyricsOverlayImpl::default());
        let shell = Arc::new(WinShellImpl::default());
        let updater = Arc::new(GithubUpdater::with_default_client(UpdaterConfig::default()).unwrap());
        let art = build_art_pipeline(rt.handle().clone(), Some(cache));

        let services = AppServices {
            api: Arc::clone(&api) as Arc<dyn MusicApi>,
            audio: Arc::clone(&player) as Arc<dyn AudioEngine>,
            lyrics_overlay: Some(overlay),
            win_shell: Some(shell),
            updater: Some(updater),
            paths,
            art,
        };

        let model = cx.update(|cx| {
            register_key_bindings(cx);
            let account = cx.new(|_| AccountEntity::new(Arc::clone(&services.api)));
            let home = cx.new(|_| HomeEntity::new(Arc::clone(&services.api)));
            let library = cx.new(|_| LibraryEntity::new(Arc::clone(&services.api)));
            let search = cx.new(|_| SearchEntity::new(Arc::clone(&services.api)));
            let player_ent = cx.new(|_| {
                PlayerEntity::new(
                    Arc::clone(&services.audio),
                    Arc::clone(&services.api),
                    services.lyrics_overlay.clone(),
                    services.win_shell.clone(),
                )
            });
            let settings_ent = cx.new(|_| {
                SettingsEntity::new(
                    settings,
                    services.paths.clone(),
                    Arc::clone(&services.audio),
                    services.lyrics_overlay.clone(),
                    services.updater.clone(),
                )
            });
            cx.new(|_| {
                AppModel::new(
                    services,
                    account,
                    home,
                    library,
                    search,
                    player_ent,
                    settings_ent,
                )
            })
        });
        let (view, visual_cx) = cx.add_window_view(|_, cx| LiltRootView::new(model.clone(), cx));
        visual_cx.run_until_parked();

        view.read_with(visual_cx, |root, cx| {
            assert!(!root.stage.read(cx).is_open());
        });

        rt.block_on(async {
            player.shutdown(Duration::from_millis(10)).await.unwrap();
        });
    }
}
